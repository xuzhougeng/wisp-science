//! Native pet activity, independent of any renderer or desktop shell.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub sessions: Vec<SessionActivity>,
    pub runs: Vec<RunActivity>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActivity {
    pub id: String,
    pub generation: u64,
    pub running: bool,
    pub waiting: bool,
    pub reviewing: bool,
    pub failed: bool,
    /// Only waiting, visible projects are navigation targets. Activity itself
    /// remains visible as a generic mood when a project is hidden for privacy.
    pub target: Option<Target>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub project_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunActivity {
    pub id: String,
    /// Empty for projects hidden by privacy mode.
    pub title: String,
}
