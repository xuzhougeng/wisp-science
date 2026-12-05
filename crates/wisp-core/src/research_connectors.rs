//! Host-independent research connector classification and delegation grants.
//! Snapshot tokens are authority metadata, never callable tool names.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

use crate::SpecialistSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ConnectorClass {
    Literature,
    External,
}

impl ConnectorClass {
    pub fn capability(self) -> &'static str {
        match self {
            Self::Literature => "literature_search",
            Self::External => "external_research",
        }
    }

    pub fn bundled(domain: &str) -> Self {
        match domain {
            "literature" | "pubmed" | "biorxiv" => Self::Literature,
            _ => Self::External,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectorResource {
    pub id: String,
    pub class: ConnectorClass,
    /// Configuration fingerprint only; hosts must hash secret-bearing data.
    pub fingerprint: String,
}

const SNAPSHOT_PREFIX: &str = "wisp_connector_snapshot:";

impl ConnectorResource {
    pub fn snapshot_token(&self) -> String {
        format!(
            "{SNAPSHOT_PREFIX}{}@{:x}",
            self.id,
            Sha256::digest(self.fingerprint.as_bytes())
        )
    }
}

pub fn snapshot_connector(token: &str) -> Option<&str> {
    let (id, digest) = token.strip_prefix(SNAPSHOT_PREFIX)?.rsplit_once('@')?;
    (!id.is_empty() && digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(id)
}

/// Shared with the legacy host: both the capability and the specialist must
/// grant a connector. None is unrestricted; an empty list permits none.
pub fn granted_connectors(
    resources: &[ConnectorResource],
    capabilities: &[String],
    specialist: Option<&SpecialistSnapshot>,
) -> HashSet<String> {
    resources
        .iter()
        .filter(|resource| {
            capabilities
                .iter()
                .any(|capability| capability == resource.class.capability())
                && specialist
                    .and_then(|expert| expert.connectors.as_ref())
                    .is_none_or(|allowed| allowed.contains(&resource.id))
        })
        .map(|resource| resource.id.clone())
        .collect()
}

/// Resource snapshots are alternatives within a capability. Ordinary tools
/// remain mandatory. Nested task ceilings and specialist restrictions narrow
/// the snapshots before the resolved grant is sealed.
pub(crate) fn scoped_tools(
    tools: &[String],
    ceiling: &[String],
    specialist: Option<&SpecialistSnapshot>,
) -> Option<Vec<String>> {
    let has_snapshots = tools.iter().any(|tool| snapshot_connector(tool).is_some());
    let selected: Vec<String> = tools
        .iter()
        .filter(|tool| {
            snapshot_connector(tool).is_none_or(|id| {
                ceiling.contains(tool)
                    && specialist
                        .and_then(|expert| expert.connectors.as_ref())
                        .is_none_or(|allowed| allowed.iter().any(|allowed| allowed == id))
            })
        })
        .cloned()
        .collect();
    (!has_snapshots
        || selected
            .iter()
            .any(|tool| snapshot_connector(tool).is_some()))
    .then_some(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn research_grants_require_the_class_and_the_specialists_exact_connector() {
        let resources = vec![
            ConnectorResource {
                id: "pubmed".into(),
                class: ConnectorClass::bundled("pubmed"),
                fingerprint: "one".into(),
            },
            ConnectorResource {
                id: "plugin:lab:search".into(),
                class: ConnectorClass::External,
                fingerprint: "two".into(),
            },
        ];
        let mut expert = SpecialistSnapshot {
            id: "e".into(),
            name: "E".into(),
            instructions: String::new(),
            model_id: None,
            skills: None,
            connectors: Some(vec!["pubmed".into()]),
        };
        let both = vec!["literature_search".into(), "external_research".into()];
        assert_eq!(
            granted_connectors(&resources, &both, Some(&expert)),
            HashSet::from(["pubmed".into()])
        );
        expert.connectors = Some(vec![]);
        assert!(granted_connectors(&resources, &both, Some(&expert)).is_empty());
        assert!(granted_connectors(&resources, &["project_read".into()], None).is_empty());
        assert_eq!(granted_connectors(&resources, &both, None).len(), 2);
        assert_eq!(
            ConnectorClass::bundled("biorxiv"),
            ConnectorClass::Literature
        );
        assert_eq!(ConnectorClass::bundled("biomart"), ConnectorClass::External);
    }

    #[test]
    fn scoped_connector_snapshots_never_expand_a_nested_grant() {
        let resource = ConnectorResource {
            id: "plugin:lab:search@v2".into(),
            class: ConnectorClass::External,
            fingerprint: "endpoint-one".into(),
        };
        let first = resource.snapshot_token();
        let mut changed = resource.clone();
        changed.fingerprint = "endpoint-two".into();
        let second = changed.snapshot_token();
        assert_ne!(first, second);
        assert_eq!(snapshot_connector(&first), Some(resource.id.as_str()));
        let tools = vec!["web_search".into(), first.clone(), second];
        let ceiling = vec!["web_search".into(), first.clone()];
        assert_eq!(scoped_tools(&tools, &ceiling, None), Some(ceiling));
        assert!(scoped_tools(&tools, &["web_search".into()], None).is_none());
        assert_eq!(snapshot_connector("wisp_connector_snapshot:x@bad"), None);
        // Ordinary tool ceilings still fail closed in the policy resolver.
        assert_eq!(
            scoped_tools(&["read".into()], &[], None),
            Some(vec!["read".into()])
        );
    }
}
