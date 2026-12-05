//! Quick actions: requests the user asks often, kept under a name and put
//! into the composer with one click, or workflows of the library started
//! as agents on what was typed, as the WebView's quick actions start
//! theirs.
//!
//! The WebView's actions name its own workflow templates, so these are
//! kept under a key of this desktop's own. The WebView's are never
//! changed; they are read only to bring over, with the workflows they
//! start, those this desktop can hold as they are.

use anyhow::{bail, ensure, Result};
pub use wisp_dto::native_quick_actions::{QuickAction, QuickActionInput};
use wisp_store::Store;

pub(crate) const KEY: &str = "desktop.quick_actions";
pub(crate) const NAME_LIMIT: usize = 60;
pub(crate) const PROMPT_LIMIT: usize = 8_000;
pub(crate) const LIMIT: usize = 40;
pub(crate) const DESCRIPTION_LIMIT: usize = 4_000;

/// What a desktop that never saved any starts with. They are the user's
/// from then on: changed or removed like any other.
pub(crate) fn starters() -> Vec<QuickAction> {
    [
        (
            "literature",
            "Research the literature",
            "Search the literature on the question below. Use the literature tools to find \
             the relevant papers, read what you can reach, and report what is established, \
             what is contested and what is unknown, each with its sources. Say which claims \
             you could not verify.\n\nQuestion: ",
        ),
        (
            "design",
            "Design the analysis",
            "Look at the data in this project and propose an analysis plan for the question \
             below: what to measure, which comparisons, which controls and confounders, and \
             what result would change the conclusion. Do not run anything yet.\n\nQuestion: ",
        ),
        (
            "interpretations",
            "Compare interpretations",
            "Give the three most plausible interpretations of the result below. For each, \
             say what it predicts that the others do not, and which check on the data in \
             this project would tell them apart.\n\nResult: ",
        ),
        (
            "summary",
            "Summarise where we are",
            "Summarise this conversation so far: what was asked, what was done, what was \
             found, what is still uncertain, and the next step you would take.",
        ),
    ]
    .into_iter()
    .map(|(id, name, prompt)| QuickAction {
        id: format!("starter-{id}"),
        name: name.into(),
        prompt: prompt.into(),
        workflow: String::new(),
        ..Default::default()
    })
    .collect()
}

pub(crate) fn builtin_literature() -> QuickAction {
    use wisp_dto::native_quick_actions::{LITERATURE_ACTION_ID, LITERATURE_DESCRIPTION};
    QuickAction {
        id: LITERATURE_ACTION_ID.into(),
        name: "Research literature".into(),
        description: LITERATURE_DESCRIPTION.into(),
        icon: "search".into(),
        workflow: wisp_core::builtin_workflows::LITERATURE_TEMPLATE_ID.into(),
        ..Default::default()
    }
}

/// Only the compiled action's label, enable state and list position are editable.
fn pin_builtin(action: &mut QuickAction) {
    if action.is_builtin() {
        let canonical = builtin_literature();
        action.prompt = canonical.prompt;
        action.workflow = canonical.workflow;
        action.description = canonical.description;
        action.icon = canonical.icon;
    }
}

pub(crate) async fn list(store: &Store) -> Vec<QuickAction> {
    let mut actions: Vec<QuickAction> = match store.get_setting(KEY).await.ok().flatten() {
        // Saved, even as an empty list: the user removed them all.
        Some(saved) => serde_json::from_str(&saved).unwrap_or_default(),
        None => starters(),
    };
    let mut found = false;
    actions.retain_mut(|action| {
        if !action.is_builtin() {
            return true;
        }
        if found {
            return false;
        }
        found = true;
        pin_builtin(action);
        true
    });
    if !found {
        actions.push(builtin_literature());
    }
    actions
}

pub(crate) async fn save(store: &Store, actions: &[QuickAction]) -> Result<()> {
    store
        .set_setting(KEY, &serde_json::to_string(actions)?)
        .await
}

/// Adds an action or changes one.
pub(crate) async fn upsert(store: &Store, mut input: QuickActionInput) -> Result<Vec<QuickAction>> {
    pin_builtin(&mut input);
    let (description, icon) = metadata(&input.description, &input.icon)?;
    let name = input.name.trim();
    // What follows a prompt is typed after it: its end is kept as written.
    let prompt = input.prompt.trim_start();
    ensure!(!name.is_empty(), "Give the action a name");
    ensure!(
        name.chars().count() <= NAME_LIMIT,
        "A name is at most {NAME_LIMIT} characters"
    );
    let workflow = input.workflow.trim();
    ensure!(
        !prompt.trim().is_empty() || !workflow.is_empty(),
        "Write what the action asks, or choose a workflow it starts"
    );
    ensure!(
        workflow.is_empty()
            || crate::workflows::list(store)
                .await
                .iter()
                .any(|known| known.id == workflow),
        "That workflow is no longer there; choose another"
    );
    ensure!(
        prompt.chars().count() <= PROMPT_LIMIT,
        "A request is at most {PROMPT_LIMIT} characters"
    );
    let mut actions = list(store).await;
    // Introducing a compiled label must not prevent editing an older personal
    // action that already used it. Renames/new actions still require a free name.
    let keeps_name = !input.id.is_empty()
        && actions
            .iter()
            .any(|action| action.id == input.id && action.name == name);
    let taken = !keeps_name
        && actions.iter().any(|action| {
            action.id != input.id && action.name.trim().to_lowercase() == name.to_lowercase()
        });
    ensure!(!taken, "Another action is already called \"{name}\"");
    if input.id.is_empty() {
        ensure!(
            actions.iter().filter(|action| !action.is_builtin()).count() < LIMIT,
            "There are already {LIMIT} quick actions; remove one first"
        );
        actions.push(QuickAction {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            prompt: prompt.into(),
            workflow: workflow.into(),
            description: description.clone(),
            icon: icon.clone(),
            enabled: input.enabled,
        });
    } else {
        let Some(action) = actions.iter_mut().find(|action| action.id == input.id) else {
            bail!("That action is no longer there");
        };
        action.name = name.into();
        action.prompt = prompt.into();
        action.workflow = workflow.into();
        action.description = description;
        action.icon = icon;
        action.enabled = input.enabled;
    }
    save(store, &actions).await?;
    Ok(actions)
}

/// Presentation metadata never becomes an agent instruction.
pub(crate) fn metadata(description: &str, icon: &str) -> Result<(String, String)> {
    let description = description.trim();
    ensure!(
        description.chars().count() <= DESCRIPTION_LIMIT,
        "A quick action description is at most {DESCRIPTION_LIMIT} characters"
    );
    let icon = icon.trim();
    ensure!(
        icon.len() <= 64
            && icon
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
        "A quick action icon must be a name of at most 64 lowercase letters, digits or hyphens"
    );
    Ok((description.into(), icon.into()))
}

pub(crate) async fn set_enabled(
    store: &Store,
    id: &str,
    enabled: bool,
) -> Result<Vec<QuickAction>> {
    let mut actions = list(store).await;
    let action = actions
        .iter_mut()
        .find(|action| action.id == id)
        .ok_or_else(|| anyhow::anyhow!("That action is no longer there"))?;
    action.enabled = enabled;
    save(store, &actions).await?;
    Ok(actions)
}

pub(crate) async fn shift(store: &Store, id: &str, earlier: bool) -> Result<Vec<QuickAction>> {
    let mut actions = list(store).await;
    let index = actions
        .iter()
        .position(|action| action.id == id)
        .ok_or_else(|| anyhow::anyhow!("That action is no longer there"))?;
    let target = if earlier {
        index.checked_sub(1)
    } else {
        index.checked_add(1).filter(|&at| at < actions.len())
    };
    if let Some(target) = target {
        actions.swap(index, target);
        save(store, &actions).await?;
    }
    Ok(actions)
}

pub(crate) async fn remove(store: &Store, id: &str) -> Result<Vec<QuickAction>> {
    ensure!(
        id != wisp_dto::native_quick_actions::LITERATURE_ACTION_ID,
        "Built-in quick actions cannot be removed; disable them instead"
    );
    let mut actions = list(store).await;
    let before = actions.len();
    actions.retain(|action| action.id != id);
    ensure!(actions.len() < before, "That action is no longer there");
    save(store, &actions).await?;
    Ok(actions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn builtin_literature_pins_behavior_but_keeps_label_enabled_and_order() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("wisp.sqlite")).await.unwrap();
        let canonical = builtin_literature();
        let mut changed = canonical.clone();
        changed.name = "我的文献调研".into();
        changed.enabled = false;
        changed.workflow = "missing".into();
        changed.prompt = "Run something else".into();
        changed.icon = "../bad".into();
        changed.description = "tampered".into();
        let saved = upsert(&store, changed).await.unwrap();
        let action = saved.last().unwrap();
        assert_eq!(action.name, "我的文献调研");
        assert!(!action.enabled);
        assert!(!action.starts_workflow());
        assert_eq!(action.workflow, canonical.workflow);
        assert_eq!(action.description, canonical.description);
        assert_eq!(action.icon, canonical.icon);
        assert_eq!(action.prompt, canonical.prompt);
        let id = action.id.clone();
        let moved = shift(&store, &id, true).await.unwrap();
        assert_eq!(moved[moved.len() - 2].id, id);
        assert_eq!(list(&store).await, moved);
        assert!(remove(&store, &id).await.is_err());
        assert_eq!(list(&store).await, moved);
        let enabled = set_enabled(&store, &id, true).await.unwrap();
        let current = enabled.iter().find(|a| a.id == id).unwrap();
        assert!(current.offered(true));
        assert!(!current.offered(false));
        assert_eq!(current.name, "我的文献调研");
        // A forged/duplicated persisted compiled row never changes its behavior.
        let mut forged = current.clone();
        forged.workflow = "other".into();
        forged.icon = "other".into();
        save(&store, &[forged.clone(), forged]).await.unwrap();
        assert_eq!(list(&store).await, [current.clone()]);
        save(&store, &[]).await.unwrap();
        assert_eq!(list(&store).await, [canonical]);
        let personal = input("old", "Research literature", "Earlier request");
        save(&store, &[personal.clone()]).await.unwrap();
        let mut edited = personal;
        edited.prompt = "Updated request".into();
        assert_eq!(
            upsert(&store, edited).await.unwrap()[0].prompt,
            "Updated request"
        );
    }

    fn input(id: &str, name: &str, prompt: &str) -> QuickActionInput {
        QuickActionInput {
            id: id.into(),
            name: name.into(),
            prompt: prompt.into(),
            workflow: String::new(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn quick_metadata_survives_updates_ordering_and_enable_changes() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("wisp.sqlite")).await.unwrap();
        let old: QuickAction =
            serde_json::from_str(r#"{"id":"old","name":"Old","prompt":"Act"}"#).unwrap();
        assert!(old.enabled);
        assert!(old.description.is_empty() && old.icon.is_empty() && old.workflow.is_empty());
        save(&store, &[old.clone()]).await.unwrap();
        let mut changed = old.clone();
        changed.description = "  中文说明\nfor browsing  ".into();
        changed.icon = "sparkles".into();
        changed.enabled = false;
        let saved = upsert(&store, changed).await.unwrap();
        assert_eq!(saved[0].description, "中文说明\nfor browsing");
        assert_eq!(saved[0].prompt, old.prompt);
        assert!(!saved[0].enabled);
        let saved = upsert(&store, input("", "Second", "Second request"))
            .await
            .unwrap();
        let second = saved
            .iter()
            .find(|action| action.name == "Second")
            .unwrap()
            .id
            .clone();
        shift(&store, &second, true).await.unwrap();
        let moved = shift(&store, &second, true).await.unwrap();
        assert_eq!(
            moved
                .iter()
                .filter(|a| !a.is_builtin())
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            [second.as_str(), "old"]
        );
        assert_eq!(shift(&store, &second, true).await.unwrap(), moved);
        let enabled = set_enabled(&store, "old", true).await.unwrap();
        assert_eq!(enabled[1].description, "中文说明\nfor browsing");
        assert_eq!(enabled[1].icon, "sparkles");
        assert!(enabled[1].enabled);
        assert_eq!(list(&store).await, enabled);
        assert!(shift(&store, "missing", true).await.is_err());
        assert!(set_enabled(&store, "missing", true).await.is_err());
        assert_eq!(list(&store).await, enabled);
    }

    #[tokio::test]
    async fn quick_metadata_validation_is_unicode_bounded_and_atomic() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("wisp.sqlite")).await.unwrap();
        let before = list(&store).await;
        let mut action = before[0].clone();
        action.description = "文".repeat(DESCRIPTION_LIMIT + 1);
        assert!(upsert(&store, action.clone()).await.is_err());
        action.description = "文".repeat(DESCRIPTION_LIMIT);
        for icon in [
            "../icons/search",
            "https://example.test/icon",
            "Search",
            "a b",
        ] {
            action.icon = icon.into();
            assert!(upsert(&store, action.clone()).await.is_err());
            assert_eq!(list(&store).await, before);
        }
        action.icon = "future-icon-2".into();
        let saved = upsert(&store, action).await.unwrap();
        assert_eq!(saved[0].description.chars().count(), DESCRIPTION_LIMIT);
        assert_eq!(saved[0].icon, "future-icon-2");
    }

    #[tokio::test]
    async fn actions_start_with_a_few_and_are_the_users_to_change_and_remove() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("wisp.sqlite")).await.unwrap();
        let start = list(&store).await;
        assert_eq!(start.len(), 5);
        assert!(start
            .iter()
            .filter(|action| !action.is_builtin())
            .all(|action| action.id.starts_with("starter-")));

        let refused = |input: QuickActionInput| {
            let store = &store;
            async move { upsert(store, input).await.unwrap_err().to_string() }
        };
        assert!(refused(input("", " ", "x")).await.contains("name"));
        assert!(refused(input("", "Mine", "  ")).await.contains("asks"));
        assert!(refused(input("", "summarise WHERE we are", "x"))
            .await
            .contains("already called"));
        assert!(refused(input("ghost", "Mine", "x"))
            .await
            .contains("no longer"));

        // A request that ends with a place to type keeps it.
        let added = upsert(&store, input("", " QC report ", "  Check the QC of: "))
            .await
            .unwrap();
        assert_eq!(added.len(), 6);
        let mine = added.last().unwrap().clone();
        assert_eq!(
            (mine.name.as_str(), mine.prompt.as_str()),
            ("QC report", "Check the QC of: ")
        );
        // A starter is changed like any other.
        let changed = upsert(&store, input("starter-summary", "Recap", "Recap this."))
            .await
            .unwrap();
        assert!(changed
            .iter()
            .any(|a| a.name == "Recap" && a.prompt == "Recap this."));
        // Removed for good: the starters do not come back.
        for action in list(&store)
            .await
            .into_iter()
            .filter(|action| !action.is_builtin())
        {
            remove(&store, &action.id).await.unwrap();
        }
        assert_eq!(list(&store).await, [builtin_literature()]);
        assert!(remove(&store, &mine.id).await.is_err());
    }

    #[tokio::test]
    async fn an_action_may_start_a_workflow_of_the_library_instead() {
        use crate::workflows::{Workflow, WorkflowTask};
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("wisp.sqlite")).await.unwrap();
        let library = crate::workflows::upsert(
            &store,
            Workflow {
                name: "Evidence review".into(),
                goal: "Weigh the evidence".into(),
                tasks: vec![WorkflowTask {
                    id: String::new(),
                    method_search: None,
                    title: "Search".into(),
                    instructions: "Find the papers.".into(),
                    after: Vec::new(),
                    capabilities: Vec::new(),
                    agent: Default::default(),
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let review = library[0].id.clone();
        // With a workflow, what it asks may be left out.
        let saved = upsert(
            &store,
            QuickActionInput {
                workflow: review.clone(),
                ..input("", "Review it", "")
            },
        )
        .await
        .unwrap();
        let action = saved.last().unwrap();
        assert_eq!(
            (action.workflow.as_str(), action.prompt.as_str()),
            (review.as_str(), "")
        );
        // Only a workflow the library has.
        let refused = upsert(
            &store,
            QuickActionInput {
                workflow: "gone".into(),
                ..input("", "Other", "")
            },
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("no longer there"), "{refused}");
        // Changed back to a request, it needs one.
        assert!(upsert(&store, input(&action.id, "Review it", ""))
            .await
            .is_err());
        // An action saved before workflows were offered reads as a request.
        let old: QuickAction =
            serde_json::from_str(r#"{"id":"a","name":"Old","prompt":"Do it."}"#).unwrap();
        assert!(old.workflow.is_empty());
    }
}
