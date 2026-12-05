//! Native named requests and workflow shortcuts. List order is display order.
use serde::{Deserialize, Serialize};

pub const LITERATURE_ACTION_ID: &str = "literature_research";
pub const LITERATURE_SKILL: &str = "literature-review";
pub const LITERATURE_DESCRIPTION: &str =
    "Prepare the selected passage for a literature-review turn in the current conversation.";
pub const LITERATURE_PROMPT: &str =
    "Research the quoted passage with the attached literature-review skill. Verify every citation, compare supporting and conflicting evidence, and clearly identify limitations, gaps, and uncertainty.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickAction {
    pub id: String,
    pub name: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// An icon identifier, never a path or URL. Unknown names use the client fallback.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn enabled() -> bool {
    true
}

impl Default for QuickAction {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            prompt: String::new(),
            workflow: String::new(),
            description: String::new(),
            icon: String::new(),
            enabled: true,
        }
    }
}

/// Empty id creates an action; otherwise all editable fields replace that action.
pub type QuickActionInput = QuickAction;

impl QuickAction {
    /// Reserved identity: user-controlled fields cannot turn this into a workflow run.
    pub fn is_builtin(&self) -> bool {
        self.id == LITERATURE_ACTION_ID
    }

    pub fn starts_workflow(&self) -> bool {
        !self.is_builtin() && !self.workflow.is_empty()
    }

    pub fn offered(&self, selected: bool) -> bool {
        self.enabled && (!self.is_builtin() || selected)
    }
}
