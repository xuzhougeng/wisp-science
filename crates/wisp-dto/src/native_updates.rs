//! The GPUI release feed. It is signed separately from the WebView feed.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "wisp.gpui.update.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema: String,
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub platforms: BTreeMap<String, Package>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Package {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// Progress shared by every native window of one host. `revision` orders
/// snapshots; `operation` binds Cancel to the action that was displayed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: u64,
    pub operation: u64,
    pub current: String,
    pub target: Option<String>,
    pub phase: Phase,
    pub offer: Option<Offer>,
    pub received: u64,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Checking,
    Current,
    Available,
    Downloading,
    Verifying,
    Ready,
    Installing,
    Installed,
    Failed,
}

impl Phase {
    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading | Self::Verifying | Self::Installing
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Installed {
    pub progress: Snapshot,
    pub bundle: String,
    pub retained_backup: Option<String>,
}

/// Display data only. Passing this back cannot manufacture a verified package.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub notes: String,
    pub release_url: String,
    pub size: u64,
}
