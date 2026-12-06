//! Encrypted browser/native-client request, shared by desktop and server hosts.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Every command a remote client may call over the encrypted tunnel: the
/// relay's web page (`crates/wisp-sync/src/remote.js`), the iOS app and the
/// Android app. A host lists what it serves in `hello.commands`, and the
/// clients enable a feature only when its command is listed, so a host that
/// serves less than this silently hides features from the phones.
///
/// It is also the whole remote surface: nothing else is reachable over the
/// tunnel. Terminal input, kernel execution, file saves and file actions,
/// references, queue edits and ACP conversations stay on the desktop.
pub const COMMANDS: &[&str] = &[
    "list_projects",
    "remote_sessions",
    "remote_attach_image",
    "native_research_calendar",
    "native_research_journey",
    "native_research_checklist_sync",
    "native_conversation_inbox",
    "native_conversation_create",
    "native_conversation_snapshot",
    "native_conversation_send",
    "native_conversation_enqueue",
    "native_conversation_queue_action",
    "native_conversation_stop",
    "native_conversation_approve",
    "native_conversation_seen",
    "native_conversation_image",
    "native_conversation_panel_file_directory",
    "native_conversation_panel_file_read",
];

#[derive(Debug, Deserialize, Serialize)]
pub struct RemoteRequest {
    pub nonce: String,
    pub seq: u64,
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub args: Value,
}

#[cfg(test)]
mod tests {
    use super::COMMANDS;

    #[test]
    fn the_remote_surface_names_each_command_once() {
        let mut names = COMMANDS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COMMANDS.len());
        assert_eq!(COMMANDS.len(), 18);
    }
}
