//! Token-free native MCP sign-in contract. Credentials never cross this boundary.
use serde::{Deserialize, Serialize};

/// Native MCP configuration shared with the desktop. Environment/header
/// credentials remain separate keyring entries, never transport fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Empty/absent inherits the application's working directory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Http {
        url: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_working_directory_is_optional_and_round_trips_without_secrets() {
        let old = serde_json::json!({"kind":"stdio", "command":"python", "args":["server.py"]});
        let transport: McpTransport = serde_json::from_value(old.clone()).unwrap();
        assert!(matches!(&transport, McpTransport::Stdio { cwd: None, .. }));
        assert_eq!(serde_json::to_value(transport).unwrap(), old);
        for cwd in [
            "C:\\Lab One\\MCP",
            "/Users/research/Lab One",
            "./servers/lab",
        ] {
            let mut saved = old.clone();
            saved["cwd"] = cwd.into();
            let transport: McpTransport = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(serde_json::to_value(transport).unwrap(), saved);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthStart {
    pub attempt_id: String,
    pub authorization_url: String,
}
