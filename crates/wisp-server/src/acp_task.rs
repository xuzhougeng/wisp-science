//! The permissions and measured budget of an approved ACP workflow task.
//! ACP programs are trusted local programs, not an OS sandbox. Requests for
//! their own tools still have to fit the grant; unknown operations fail closed.

use serde_json::Value;
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, Mutex},
};
use wisp_acp::{AcpPermissionKind, AcpPermissionRequest, AcpUpdateKind, AcpUsageUpdate};
use wisp_core::{AgentSpec, AgentUsage};

pub(crate) struct Grant {
    pub attempt: String,
    pub spec: AgentSpec,
    pub usage: Arc<Mutex<AgentUsage>>,
    pub connector_tools: HashSet<String>,
}

impl Grant {
    /// Only grant one invocation. An agent offering only `allow_always` cannot
    /// turn one workflow's approval into permission for future work.
    pub fn permission(&self, request: &AcpPermissionRequest, root: &Path) -> Option<String> {
        let allowed = self.allows(&request.tool_call, root);
        request
            .options
            .iter()
            .find(|option| allowed && option.kind == AcpPermissionKind::AllowOnce)
            .or_else(|| {
                request.options.iter().find(|option| {
                    matches!(
                        option.kind,
                        AcpPermissionKind::RejectOnce | AcpPermissionKind::RejectAlways
                    )
                })
            })
            .map(|option| option.id.clone())
    }

    fn allows(&self, call: &Value, root: &Path) -> bool {
        let permissions = &self.spec.permissions;
        // A human title is not a tool identity when the protocol supplies a
        // machine name. When there is only a title, require an exact tool name.
        let names: Vec<&str> = ["name", "toolName", "tool_name"]
            .iter()
            .filter_map(|key| call.get(key).and_then(Value::as_str))
            .collect();
        let names = if names.is_empty() {
            call.get("title")
                .and_then(Value::as_str)
                .into_iter()
                .collect()
        } else {
            names
        };
        if names.is_empty() {
            return false;
        }
        let kind = call.get("kind").and_then(Value::as_str).unwrap_or("other");
        names.into_iter().all(|name| {
            let name = name.strip_prefix("wisp_").unwrap_or(name);
            let tool = match name {
                "read_file" => "read",
                "write_file" => "write",
                name => name,
            };
            if self.connector_tools.contains(tool) {
                return permissions.network
                    && matches!(kind, "read" | "search" | "fetch" | "other");
            }
            if !permissions.tools.iter().any(|allowed| allowed == tool) {
                return false;
            }
            match tool {
                "read" | "search" | "grep" | "write" | "edit" => {
                    let write = matches!(tool, "write" | "edit");
                    let kind_ok = if write {
                        matches!(kind, "edit" | "other")
                    } else {
                        matches!(kind, "read" | "search" | "other")
                    };
                    // The current capability registry grants the whole project;
                    // narrower future path grants must not silently become that.
                    if !kind_ok
                        || (write && !permissions.write)
                        || !permissions.paths.iter().any(|p| p == "project://**")
                    {
                        return false;
                    }
                    let mut paths = Vec::new();
                    collect_paths(call, None, &mut paths);
                    !paths.is_empty()
                        && paths.iter().all(|path| {
                            let path = path.strip_prefix("project://").unwrap_or(path);
                            !path.starts_with('~')
                                && wisp_tools::safety::validate_file_path(root, path).is_ok()
                        })
                }
                // These operations execute through the filtered Wisp bridge,
                // whose tools retain their normal context and safety checks.
                "run_in_context" | "get_run" | "cancel_run" => {
                    permissions.execute && matches!(kind, "execute" | "read" | "other")
                }
                _ => false,
            }
        })
    }

    pub fn bridge_tools(&self) -> Vec<String> {
        ["run_in_context", "get_run", "cancel_run"]
            .into_iter()
            .filter(|tool| {
                self.spec.permissions.execute
                    && self.spec.permissions.tools.iter().any(|name| name == tool)
            })
            .map(str::to_owned)
            .chain(
                self.connector_tools
                    .iter()
                    .filter(|_| self.spec.permissions.network)
                    .cloned(),
            )
            .collect()
    }
}

fn collect_paths<'a>(value: &'a Value, key: Option<&str>, paths: &mut Vec<&'a str>) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                collect_paths(value, Some(key), paths);
            }
        }
        Value::Array(values) => {
            for value in values {
                collect_paths(value, key, paths);
            }
        }
        Value::String(value)
            if key.is_some_and(|key| {
                let key = key.to_ascii_lowercase();
                key.contains("path")
                    || key.contains("file")
                    || key.contains("location")
                    || key == "cwd"
                    || matches!(
                        key.as_str(),
                        "directory" | "dir" | "source" | "destination" | "target" | "src" | "dest"
                    )
            }) =>
        {
            paths.push(value)
        }
        _ => {}
    }
}

#[derive(Default)]
pub(crate) struct Meter {
    calls: HashSet<String>,
    tokens_reported: bool,
    cost_reported: bool,
}

impl Meter {
    pub fn update(
        &mut self,
        grant: &Grant,
        kind: AcpUpdateKind,
        payload: &Value,
        update: Option<&AcpUsageUpdate>,
    ) -> Result<(), String> {
        let mut usage = grant.usage.lock().unwrap();
        if matches!(
            kind,
            AcpUpdateKind::ToolCall | AcpUpdateKind::ToolCallUpdate
        ) {
            if let Some(id) = payload.get("toolCallId").and_then(Value::as_str) {
                self.calls.insert(id.into());
            }
            usage.tool_calls = self.calls.len() as u64;
        }
        if let Some(update) = update {
            // ACP reports context occupancy, not billed input/output totals.
            // Keep the maximum so compaction cannot reset a task's allowance.
            usage.input_tokens = usage.input_tokens.max(update.used);
            self.tokens_reported = true;
            if let Some(cost) = &update.cost {
                if !cost.currency.eq_ignore_ascii_case("USD")
                    || !cost.amount.is_finite()
                    || cost.amount < 0.0
                    || cost.amount > u64::MAX as f64 / 1_000_000.0
                {
                    return Err("ACP reported a cost that cannot be enforced in USD".into());
                }
                usage.cost_microunits = usage
                    .cost_microunits
                    .max((cost.amount * 1_000_000.0).round() as u64);
                self.cost_reported = true;
            }
        }
        let budget = &grant.spec.budget;
        if budget
            .max_tokens
            .is_some_and(|limit| limit > 0 && usage.input_tokens > u64::from(limit))
        {
            return Err("ACP task exceeded its token budget".into());
        }
        if budget
            .max_tool_calls
            .is_some_and(|limit| limit > 0 && usage.tool_calls > u64::from(limit))
        {
            return Err("ACP task exceeded its tool-call budget".into());
        }
        if budget
            .max_cost_microunits
            .is_some_and(|limit| limit > 0 && usage.cost_microunits > limit)
        {
            return Err("ACP task exceeded its cost budget".into());
        }
        Ok(())
    }

    pub fn finish(&self, grant: &Grant) -> Result<(), String> {
        let budget = &grant.spec.budget;
        if budget.max_tokens.is_some_and(|limit| limit > 0) && !self.tokens_reported {
            return Err(
                "ACP agent did not report usage required to enforce its token budget".into(),
            );
        }
        if budget.max_cost_microunits.is_some_and(|limit| limit > 0) && !self.cost_reported {
            return Err("ACP agent did not report cost required to enforce its cost budget".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wisp_acp::{AcpPermissionOption, AcpUsageCost};

    fn grant() -> Grant {
        Grant {
            attempt: "attempt".into(),
            spec: serde_json::from_value(json!({
                "agent_id": "test", "role": "researcher", "backend": "acp", "prompt_template": "test",
                "permissions": {"tools": ["read", "write", "run_in_context"],
                    "paths": ["project://**"], "write": false, "execute": false, "network": false}
            })).unwrap(),
            usage: Arc::default(),
            connector_tools: HashSet::new(),
        }
    }

    #[test]
    fn research_permissions_accept_only_the_exact_offered_connector_tools() {
        let root = tempfile::tempdir().unwrap();
        let mut grant = grant();
        grant.connector_tools.insert("lab__lookup".into());
        assert!(!grant.allows(&json!({"toolName":"wisp_lab__lookup"}), root.path()));
        grant.spec.permissions.network = true;
        assert!(grant.allows(
            &json!({"toolName":"wisp_lab__lookup","kind":"fetch"}),
            root.path()
        ));
        assert_eq!(grant.bridge_tools(), ["lab__lookup"]);
        for call in [
            json!({"toolName":"web_search"}),
            json!({"toolName":"lab__delete"}),
            json!({"name":"shell","title":"lab__lookup"}),
            json!({"toolName":"lab__lookup","kind":"edit"}),
        ] {
            assert!(!grant.allows(&call, root.path()), "{call}");
        }
    }

    #[test]
    fn workflow_acp_permissions_are_bounded_and_never_allow_always() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("data.txt"), "data").unwrap();
        let mut grant = grant();
        let mut request = AcpPermissionRequest {
            request_id: "1".into(),
            session_id: "s".into(),
            tool_call: json!({"title":"Read data", "toolName":"read", "kind":"read", "rawInput":{"path":"data.txt"}}),
            options: [
                AcpPermissionKind::AllowOnce,
                AcpPermissionKind::AllowAlways,
                AcpPermissionKind::RejectOnce,
            ]
            .into_iter()
            .enumerate()
            .map(|(i, kind)| AcpPermissionOption {
                id: i.to_string(),
                name: String::new(),
                kind,
            })
            .collect(),
        };
        assert_eq!(
            grant.permission(&request, temp.path()).as_deref(),
            Some("0")
        );
        for call in [
            json!({"title":"read", "rawInput":{"path":"../outside.txt"}}),
            json!({"title":"read", "rawInput":{}}),
            json!({"title":"read", "kind":"execute", "rawInput":{"path":"data.txt"}}),
            json!({"toolName":"read", "name":"shell", "rawInput":{"path":"data.txt"}}),
            json!({"title":"write", "rawInput":{"path":"data.txt"}}),
            json!({"title":"shell", "rawInput":{"command":"echo hi"}}),
            json!({"title":"run_in_context", "kind":"execute"}),
            json!({"title":"http_fetch"}),
        ] {
            request.tool_call = call;
            assert_eq!(
                grant.permission(&request, temp.path()).as_deref(),
                Some("2"),
                "{:?}",
                request.tool_call
            );
        }
        grant.spec.permissions.write = true;
        request.tool_call = json!({"title":"write", "kind":"edit", "rawInput":{"path":"data.txt"}});
        assert_eq!(
            grant.permission(&request, temp.path()).as_deref(),
            Some("0")
        );
        request.options.remove(0);
        assert_eq!(
            grant.permission(&request, temp.path()).as_deref(),
            Some("2")
        );
        assert!(grant.bridge_tools().is_empty());
        grant.spec.permissions.execute = true;
        assert_eq!(grant.bridge_tools(), ["run_in_context"]);
    }

    #[test]
    fn workflow_acp_usage_requires_reporting_and_keeps_high_water_marks() {
        let mut grant = grant();
        grant.spec.budget.max_tokens = Some(100);
        grant.spec.budget.max_tool_calls = Some(1);
        grant.spec.budget.max_cost_microunits = Some(50_000);
        let mut meter = Meter::default();
        assert!(meter.finish(&grant).unwrap_err().contains("usage"));
        let mut usage = AcpUsageUpdate {
            used: 80,
            size: 1000,
            cost: None,
        };
        meter
            .update(&grant, AcpUpdateKind::Usage, &Value::Null, Some(&usage))
            .unwrap();
        assert!(meter.finish(&grant).unwrap_err().contains("cost"));
        usage.used = 20;
        usage.cost = Some(AcpUsageCost {
            amount: 0.04,
            currency: "USD".into(),
        });
        meter
            .update(&grant, AcpUpdateKind::Usage, &Value::Null, Some(&usage))
            .unwrap();
        meter.finish(&grant).unwrap();
        assert_eq!(grant.usage.lock().unwrap().input_tokens, 80);
        let call = json!({"toolCallId":"one"});
        meter
            .update(&grant, AcpUpdateKind::ToolCall, &call, None)
            .unwrap();
        meter
            .update(&grant, AcpUpdateKind::ToolCallUpdate, &call, None)
            .unwrap();
        assert_eq!(grant.usage.lock().unwrap().tool_calls, 1);
        assert!(meter
            .update(
                &grant,
                AcpUpdateKind::ToolCall,
                &json!({"toolCallId":"two"}),
                None
            )
            .unwrap_err()
            .contains("tool-call"));
        grant.spec.budget.max_tool_calls = None;
        usage.used = 101;
        assert!(meter
            .update(&grant, AcpUpdateKind::Usage, &Value::Null, Some(&usage))
            .unwrap_err()
            .contains("token"));
        grant.spec.budget.max_tokens = None;
        usage.cost.as_mut().unwrap().amount = 0.06;
        assert!(meter
            .update(&grant, AcpUpdateKind::Usage, &Value::Null, Some(&usage))
            .unwrap_err()
            .contains("cost"));
        usage.cost.as_mut().unwrap().currency = "EUR".into();
        assert!(meter
            .update(&grant, AcpUpdateKind::Usage, &Value::Null, Some(&usage))
            .unwrap_err()
            .contains("USD"));
    }
}
