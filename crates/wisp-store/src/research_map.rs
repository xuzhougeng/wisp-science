//! Read-time relationships. Keep the editable graph, checkpoint contents and
//! sync generation untouched. Only connect endpoints visible in this scope.
pub(crate) mod scripts;

use crate::{
    artifact_node_id, publications::source_node_id, run_node_id, workspace_path_of,
    EvidenceSourceKind, ResearchEdge, ResearchGraph, ResearchNode, ResearchNodeKind as Kind,
    StateScope, Store,
};
use anyhow::Result;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};

struct Map<'a> {
    project: &'a str,
    graph: ResearchGraph,
    nodes: HashSet<String>,
    links: HashMap<(String, String, String), usize>,
}

impl<'a> Map<'a> {
    fn new(project: &'a str, mut graph: ResearchGraph) -> Self {
        let nodes = graph.nodes.iter().map(|n| n.id.clone()).collect();
        let mut links = HashMap::new();
        for (i, e) in graph.edges.iter_mut().enumerate() {
            links.insert(
                (e.source_id.clone(), e.target_id.clone(), e.relation.clone()),
                i,
            );
            // Custom graph metadata may come from the agent. It cannot assert
            // that a relationship was reviewed by a human.
            let mut data = metadata(&e.metadata_json);
            data["origin"] = json!("recorded");
            e.metadata_json = data.to_string();
        }
        Self {
            project,
            graph,
            nodes,
            links,
        }
    }

    fn node(&mut self, id: &str, kind: Kind, title: &str, reference: &str, at: i64, meta: Value) {
        if self.nodes.insert(id.to_owned()) {
            self.graph.nodes.push(ResearchNode {
                id: id.to_owned(),
                project_id: self.project.to_owned(),
                kind,
                title: title.to_owned(),
                ref_id: Some(reference.to_owned()),
                metadata_json: meta.to_string(),
                created_at: at,
                updated_at: at,
            });
        }
    }

    fn link(&mut self, from: &str, to: &str, relation: &str, at: i64, mut data: Value) {
        if from == to || !self.nodes.contains(from) || !self.nodes.contains(to) {
            return;
        }
        let key = (from.to_owned(), to.to_owned(), relation.to_owned());
        if data.get("origin").is_none() {
            data["origin"] = json!("recorded");
        }
        if let Some(&index) = self.links.get(&key) {
            // A run's compatibility link and its immutable output are one edge.
            // Keep exact versions even when the same path was written twice.
            let edge = &mut self.graph.edges[index];
            let mut prior = metadata(&edge.metadata_json);
            if data["origin"] == "inferred" && prior["origin"] != "inferred" {
                return;
            }
            if let Some(v) = data.get("version") {
                if let Some(old) = prior.get("version").cloned().filter(|old| old != v) {
                    let versions = prior
                        .as_object_mut()
                        .unwrap()
                        .entry("versions")
                        .or_insert_with(|| json!([old]));
                    if let Some(values) = versions.as_array_mut() {
                        if !values.contains(v) {
                            values.push(v.clone());
                        }
                    }
                }
            }
            prior
                .as_object_mut()
                .unwrap()
                .extend(data.as_object().unwrap().clone());
            edge.metadata_json = prior.to_string();
            return;
        }
        let index = self.graph.edges.len();
        self.links.insert(key, index);
        self.graph.edges.push(ResearchEdge {
            id: format!("view:{index}"),
            project_id: self.project.to_owned(),
            source_id: from.to_owned(),
            target_id: to.to_owned(),
            relation: relation.to_owned(),
            metadata_json: data.to_string(),
            created_at: at,
        });
    }
}

fn metadata(raw: &str) -> Value {
    match serde_json::from_str(raw) {
        Ok(Value::Object(m)) => Value::Object(m),
        _ => json!({}),
    }
}

fn path_key(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    if cfg!(windows) {
        path.to_ascii_lowercase()
    } else {
        path.to_owned()
    }
}

struct Version {
    node: String,
    checksum: Option<String>,
    id: String,
    at: i64,
}

#[derive(Default)]
struct Files {
    versions: HashMap<String, String>,
    paths: HashMap<String, Vec<Version>>,
    assets: HashMap<String, Vec<String>>,
    downloads: HashMap<String, Vec<(String, String)>>,
}

impl Files {
    fn new(graph: &ResearchGraph) -> Self {
        let mut files = Self::default();
        for node in &graph.nodes {
            if node.kind == Kind::DataAsset {
                if let Some(reference) = node.ref_id.as_deref().filter(|r| !r.trim().is_empty()) {
                    let path = workspace_path_of(reference).unwrap_or(reference);
                    if let Some(source) =
                        metadata(&node.metadata_json)["source"]
                            .as_str()
                            .filter(|s| {
                                !s.is_empty()
                                    && !path.is_empty()
                                    && !path.starts_with(['/', '\\'])
                                    && !path.contains(':')
                                    && path
                                        .split(['/', '\\'])
                                        .all(|s| !matches!(s, "" | "." | ".."))
                            })
                    {
                        files
                            .downloads
                            .entry(source.to_owned())
                            .or_default()
                            .push((node.id.clone(), path_key(path)));
                    }
                    files
                        .assets
                        .entry(path_key(path))
                        .or_default()
                        .push(node.id.clone());
                }
            }
        }
        files
    }

    // Portable projects may have moved across operating systems. Match both
    // the recorded remote endpoint and the complete relative destination.
    fn downloaded(&self, command: &str) -> Option<(&str, &str)> {
        let (source, dest) = command
            .strip_prefix("download ")?
            .rsplit_once(" -> local:")?;
        let dest = dest.replace('\\', "/");
        let windows = dest.as_bytes().get(1) == Some(&b':') || dest.starts_with("//");
        let mut matches = self.downloads.get(source)?.iter().filter(|(_, path)| {
            let Some(start) = dest.len().checked_sub(path.len()) else {
                return false;
            };
            (start == 0 || dest.as_bytes()[start - 1] == b'/')
                && dest.get(start..).is_some_and(|tail| {
                    tail == path || (windows && tail.eq_ignore_ascii_case(path))
                })
        });
        let (node, path) = matches.next()?;
        (matches.next().is_none() && self.asset(path)? == node).then_some((node, path))
    }

    // Only an unambiguous full project path may suggest a relationship.
    // A basename mentioned in a title or a command is never enough.
    fn asset(&self, path: &str) -> Option<&str> {
        match self.assets.get(&path_key(path))?.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }
}

impl Store {
    pub async fn research_map_in_scope(&self, scope: &StateScope) -> Result<ResearchGraph> {
        if let Some(store) = self.route_project(scope.project_id()).await? {
            return Box::pin(store.research_map_in_scope(scope)).await;
        }
        scope.validate()?;
        let project = scope.project_id();
        let branch = match scope {
            StateScope::Mainline { .. } => None,
            StateScope::Exploration { exploration_id, .. } => Some(exploration_id.as_str()),
        };
        let mut map = Map::new(project, self.research_graph_in_scope(scope).await?);
        let mut files = Files::new(&map.graph);
        let mut sessions = HashMap::new();
        for row in sqlx::query(
            "SELECT f.id, COALESCE(NULLIF(trim(f.title),''), f.agent_name) AS title,
            f.created_at, EXISTS(SELECT 1 FROM codex_imports c WHERE c.frame_id=f.id) AS imported
            FROM frames f WHERE f.project_id=? AND f.exploration_id IS ?",
        )
        .bind(project)
        .bind(branch)
        .fetch_all(&self.pool)
        .await?
        {
            sessions.insert(
                row.try_get::<String, _>("id")?,
                Session {
                    title: row.try_get("title")?,
                    at: row.try_get("created_at")?,
                    imported: row.try_get("imported")?,
                },
            );
        }
        // Baseline runs may already be in the stored graph. Never pull later
        // frame details from the mainline into a branch.
        for row in sqlx::query(
            "SELECT id,frame_id,title,created_at,kind,
            CASE WHEN kind='file_transfer' AND status='succeeded' THEN command END AS download FROM runs
            WHERE project_id=? AND exploration_id IS ? ORDER BY created_at,id",
        )
        .bind(project)
        .bind(branch)
        .fetch_all(&self.pool)
        .await?
        {
            let id: String = row.try_get("id")?;
            let node = run_node_id(&id);
            let at = row.try_get("created_at")?;
            map.node(&node, Kind::Run, row.try_get("title")?, &id, at, json!({}));
            if let Some((asset, path)) = row.try_get::<Option<&str>, _>("download")?
                .and_then(|cmd|files.downloaded(cmd)) {
                map.link(&node, asset, "downloaded", at,
                    json!({"origin":"inferred","path":path,"basis":"source_and_destination"}));
            }
            if let Some(frame) = row.try_get::<Option<String>, _>("frame_id")? {
                let session = session_node(&mut map, &sessions, &frame);
                map.link(
                    &session,
                    &node,
                    "ran",
                    at,
                    json!({"kind":row.try_get::<String,_>("kind")?}),
                );
            }
        }
        let rows = sqlx::query("SELECT a.id,a.filename,a.root_frame_id,a.logical_key,v.id AS version,
            v.created_at,v.checksum,v.producing_run_id, o.run_id AS output_run
            FROM artifacts a JOIN artifact_versions v ON v.artifact_id=a.id
            LEFT JOIN run_outputs o ON o.artifact_version_id=v.id
            WHERE a.project_id=?1 AND (a.exploration_id IS ?2 OR (a.exploration_id IS NULL AND EXISTS(
              SELECT 1 FROM explorations x JOIN exploration_baseline_artifact_heads b
              ON b.checkpoint_id=x.checkpoint_id WHERE x.id=?2 AND b.artifact_version_id=v.id)))
            ORDER BY v.created_at,v.version_number,v.id")
            .bind(project).bind(branch).fetch_all(&self.pool).await?;
        for row in rows {
            let id: String = row.try_get("id")?;
            let node = artifact_node_id(&id);
            let version: String = row.try_get("version")?;
            let at = row.try_get("created_at")?;
            map.node(
                &node,
                Kind::Artifact,
                row.try_get("filename")?,
                &id,
                at,
                json!({}),
            );
            if let Some(run) = row
                .try_get::<Option<String>, _>("producing_run_id")?
                .or(row.try_get("output_run")?)
            {
                map.link(
                    &run_node_id(&run),
                    &node,
                    "produced",
                    at,
                    json!({"version":version}),
                );
            }
            if files
                .versions
                .insert(version.clone(), node.clone())
                .is_some()
            {
                continue;
            }
            if let Some(frame) = row.try_get::<Option<String>, _>("root_frame_id")? {
                let session = session_node(&mut map, &sessions, &frame);
                // Ownership is known even for files imported from another agent.
                // It does not prove that this session generated the bytes.
                map.link(&session, &node, "registered", at, json!({}));
            }
            let key: Option<String> = row.try_get("logical_key")?;
            if let Some(path) = key.as_deref().and_then(workspace_path_of) {
                if let Some(asset) = files.asset(path) {
                    map.link(
                        asset,
                        &node,
                        "same_path",
                        at,
                        json!({"origin":"inferred","path":path}),
                    );
                }
                files
                    .paths
                    .entry(path_key(path))
                    .or_default()
                    .push(Version {
                        node,
                        id: version,
                        checksum: row.try_get("checksum")?,
                        at,
                    });
            }
        }
        self.map_inputs(&mut map, &files, branch).await?;
        self.map_executions(&mut map, &files, &sessions, branch)
            .await?;
        if branch.is_none() {
            self.map_recaps(&mut map, &files, &sessions).await?;
            self.map_archives(&mut map, &files, &sessions).await?;
            self.map_publications(&mut map, &files).await?;
            self.map_scripts(&mut map, &files, &sessions).await?;
        }
        Ok(map.graph)
    }

    async fn map_inputs(
        &self,
        map: &mut Map<'_>,
        files: &Files,
        branch: Option<&str>,
    ) -> Result<()> {
        let project = map.project;
        for row in sqlx::query(
            "SELECT i.*,x.kind AS resource_kind FROM run_inputs i JOIN runs r ON i.run_id=r.id
            LEFT JOIN external_resources x ON x.id=i.external_resource_id AND x.project_id=r.project_id
              AND (x.exploration_id IS ?2 OR (x.exploration_id IS NULL AND EXISTS(
                SELECT 1 FROM explorations e JOIN exploration_baseline_entities b ON b.checkpoint_id=e.checkpoint_id
                  WHERE e.id=?2 AND b.entity_kind='external_resource' AND b.entity_id=x.id)))
            WHERE r.project_id=?1 AND r.exploration_id IS ?2 ORDER BY i.created_at,i.id",
        )
        .bind(project)
        .bind(branch)
        .fetch_all(&self.pool)
        .await?
        {
            let run = run_node_id(row.try_get("run_id")?);
            let reference: String = row.try_get("source_ref")?;
            let version: Option<String> = row.try_get("artifact_version_id")?;
            let at = row.try_get("created_at")?;
            let external: Option<String> = row.try_get("external_resource_id")?;
            let src = if let Some(id) = external.as_deref() {
                let Some(kind) = row.try_get::<Option<String>, _>("resource_kind")? else {continue};
                let node = source_node_id(EvidenceSourceKind::ExternalResource, id);
                // Do not expose the URI, access instructions or a signed query string.
                map.node(&node, Kind::DataAsset, &format!("{kind} · {}", id.chars().take(8).collect::<String>()), id, at, json!({}));
                Some(node)
            } else if let Some(id) = &version {
                let Some(node) = files.versions.get(id) else {continue};
                Some(node.clone())
            } else { None };
            let confidence: String = row.try_get("confidence")?;
            let role: String = row.try_get("role")?;
            let basis: String = row.try_get("basis")?;
            if let Some(from) = src.as_deref().or_else(|| files.asset(&reference)) {
                let origin = if src.is_some() && confidence == "exact" && basis != "inferred" {
                    "recorded"
                } else {
                    "inferred"
                };
                let mut details = json!({"origin":origin,"role":role,"confidence":confidence,"basis":basis});
                if let Some(version)=version {details["version"]=json!(version);}
                if external.is_none() {details["path"]=json!(reference);}
                map.link(from,&run,"input_to",at,details);
            }
        }
        for row in sqlx::query(
            "SELECT d.* FROM artifact_dependencies d JOIN artifact_versions v
            ON v.id=d.artifact_version_id JOIN artifacts a ON a.id=v.artifact_id
            WHERE a.project_id=? AND a.exploration_id IS ? ORDER BY d.created_at,d.id",
        )
        .bind(project)
        .bind(branch)
        .fetch_all(&self.pool)
        .await?
        {
            let input: String = row.try_get("depends_on_version_id")?;
            let output: String = row.try_get("artifact_version_id")?;
            if let (Some(from), Some(to)) =
                (files.versions.get(&input), files.versions.get(&output))
            {
                let confidence: String = row.try_get("confidence")?;
                let basis: String = row.try_get("basis")?;
                let origin = if confidence == "exact" && basis != "inferred" {
                    "recorded"
                } else {
                    "inferred"
                };
                map.link(from,to,"contributed_to",row.try_get("created_at")?,
                    json!({"origin":origin,"confidence":confidence,"basis":basis,"input_version":input,"version":output}));
            }
        }
        Ok(())
    }
}

struct Session {
    title: String,
    at: i64,
    imported: bool,
}

fn session_node(map: &mut Map<'_>, sessions: &HashMap<String, Session>, frame: &str) -> String {
    let id = format!("session:{frame}");
    if let Some(s) = sessions.get(frame) {
        map.node(
            &id,
            Kind::Session,
            &s.title,
            frame,
            s.at,
            json!({"imported":s.imported}),
        );
    }
    id
}

struct Execution {
    node: String,
    id: String,
    frame: String,
    title: String,
    tool: String,
    at: i64,
}

impl Execution {
    fn add(&self, map: &mut Map<'_>, sessions: &HashMap<String, Session>) {
        let session = session_node(map, sessions, &self.frame);
        if !map
            .links
            .contains_key(&(session.clone(), self.node.clone(), "executed".to_owned()))
        {
            map.node(
                &self.node,
                Kind::Execution,
                &self.title,
                &self.id,
                self.at,
                json!({"tool":self.tool,"frame":self.frame}),
            );
            map.link(&session, &self.node, "executed", self.at, json!({}));
        }
    }
}

impl Store {
    async fn map_executions(
        &self,
        map: &mut Map<'_>,
        files: &Files,
        sessions: &HashMap<String, Session>,
        branch: Option<&str>,
    ) -> Result<()> {
        // Two bulk reads, never one query per file. File contents, prompts,
        // stdout, code and absolute transcript paths do not enter this view.
        let mut hashes = HashMap::new();
        for row in sqlx::query(
            "WITH measured AS (
            SELECT execution_id,path,sha256,0 AS written FROM execution_inputs
            UNION ALL SELECT execution_id,path,sha256,1 FROM execution_outputs)
            SELECT m.* FROM measured m JOIN execution_log e ON e.id=m.execution_id
            JOIN frames f ON f.id=e.frame_id WHERE f.project_id=? AND f.exploration_id IS ?",
        )
        .bind(map.project)
        .bind(branch)
        .fetch_all(&self.pool)
        .await?
        {
            let key = (
                row.try_get::<String, _>("execution_id")?,
                row.try_get::<bool, _>("written")?,
                path_key(row.try_get("path")?),
            );
            hashes.insert(key, row.try_get::<String, _>("sha256")?);
        }
        let mut writers = HashMap::<_, usize>::new();
        let mut writes = BTreeMap::<String, Vec<usize>>::new();
        let mut executions = Vec::new();
        let rows = sqlx::query("SELECT e.id,e.frame_id,e.cell_index,e.language,e.tool,e.created_at,e.files_read,e.files_written
            FROM execution_log e JOIN frames f ON f.id=e.frame_id WHERE f.project_id=? AND f.exploration_id IS ?
            ORDER BY e.created_at,e.cell_index,e.id")
            .bind(map.project).bind(branch).fetch_all(&self.pool).await?;
        for row in rows {
            let id: String = row.try_get("id")?;
            let at: i64 = row.try_get("created_at")?;
            let frame: String = row.try_get("frame_id")?;
            let cell: i64 = row.try_get("cell_index")?;
            let language: String = row.try_get("language")?;
            let tool: String = row.try_get("tool")?;
            let title = format!(
                "{} #{}",
                if language.is_empty() {
                    &tool
                } else {
                    &language
                },
                cell
            );
            let evidence_id = source_node_id(EvidenceSourceKind::ExecutionLog, &id);
            let exec = if map.nodes.contains(&evidence_id) {
                evidence_id
            } else {
                format!("execution:{id}")
            };
            let read: Vec<String> =
                serde_json::from_str(row.try_get("files_read")?).unwrap_or_default();
            let written: Vec<String> =
                serde_json::from_str(row.try_get("files_written")?).unwrap_or_default();
            let index = executions.len();
            executions.push(Execution {
                node: exec,
                id,
                frame,
                title,
                tool,
                at,
            });
            let current = &executions[index];
            if map.nodes.contains(&current.node) {
                current.add(map, sessions);
            }
            for path in read {
                let key = path_key(&path);
                let hash = hashes.get(&(current.id.clone(), false, key.clone()));
                if let Some(hash) = hash {
                    if let Some(&previous) = writers.get(&(key.clone(), hash.clone())) {
                        let parent = &executions[previous];
                        if parent.at < at || parent.frame == current.frame {
                            current.add(map, sessions);
                            parent.add(map, sessions);
                            map.link(
                                &parent.node,
                                &current.node,
                                "passed_content",
                                at,
                                json!({"origin":"checksum","path":path,"sha256":hash}),
                            );
                        }
                    }
                }
                let versions = files.paths.get(&key).map(Vec::as_slice).unwrap_or_default();
                let matched = versions
                    .iter()
                    .rev()
                    .find(|v| hash.is_some() && v.checksum.as_ref() == hash);
                // Never skip over a conflicting version to pick an older, unmeasured one.
                let likely = versions
                    .iter()
                    .rev()
                    .find(|v| v.at <= at)
                    .filter(|v| hash.is_none() || v.checksum.is_none());
                if let Some(v) = matched.or(likely) {
                    current.add(map, sessions);
                    let origin = if matched.is_some() {
                        "checksum"
                    } else {
                        "inferred"
                    };
                    map.link(
                        &v.node,
                        &current.node,
                        "input_to",
                        at,
                        json!({"origin":origin,"path":path,"version":v.id}),
                    );
                } else if versions.is_empty() {
                    if let Some(asset) = files.asset(&path) {
                        current.add(map, sessions);
                        map.link(
                            asset,
                            &current.node,
                            "input_to",
                            at,
                            json!({"origin":"inferred","path":path}),
                        );
                    }
                }
            }
            for path in written {
                let key = path_key(&path);
                if let Some(hash) = hashes.get(&(current.id.clone(), true, key.clone())) {
                    writers.insert((key.clone(), hash.clone()), index);
                }
                if files.paths.contains_key(&key) {
                    writes.entry(key).or_default().push(index);
                }
            }
        }
        // Pick a writer per registered version, not a version for every writer.
        // As in producing_execution, measured content wins over timing. For an
        // unmeasured write, only the last eligible writer can be inferred.
        for (path, indices) in writes {
            for v in &files.paths[&path] {
                let matched = v
                    .checksum
                    .as_ref()
                    .and_then(|h| writers.get(&(path.clone(), h.clone())));
                let (index, origin) = if let Some(&index) = matched {
                    (index, "checksum")
                } else {
                    let end = indices.partition_point(|&i| executions[i].at <= v.at);
                    let Some(&index) = indices[..end].last() else {
                        continue;
                    };
                    if v.checksum.is_some()
                        && hashes.contains_key(&(executions[index].id.clone(), true, path.clone()))
                    {
                        continue;
                    }
                    (index, "inferred")
                };
                let writer = &executions[index];
                writer.add(map, sessions);
                map.link(
                    &writer.node,
                    &v.node,
                    "produced",
                    writer.at,
                    json!({"origin":origin,"path":path,"version":v.id}),
                );
            }
        }
        Ok(())
    }

    /// Only confirmed, cited findings that still have a visible source.
    /// Editing the text clears its citations in the recap editor.
    async fn map_recaps(
        &self,
        map: &mut Map<'_>,
        files: &Files,
        sessions: &HashMap<String, Session>,
    ) -> Result<()> {
        let rows = sqlx::query(
            "SELECT id,day_start,recap_json FROM research_recaps
              WHERE project_id=? AND status='confirmed' ORDER BY day_start,id",
        )
        .bind(map.project)
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let id: String = row.try_get("id")?;
            let at: i64 = row.try_get("day_start")?;
            let recap: wisp_dto::ResearchRecap = serde_json::from_str(row.try_get("recap_json")?)?;
            for (index, item) in recap.findings.iter().enumerate() {
                let finding = format!("recap:{id}:{index}");
                for source in item.refs.iter().filter_map(|&i| recap.sources.get(i)) {
                    let from = match source.kind.as_str() {
                        "artifact" => files.versions.get(&source.id).cloned(),
                        "run" => Some(run_node_id(&source.id)),
                        "record" => Some(source.id.clone()),
                        "session" if sessions.contains_key(&source.id) => {
                            Some(session_node(map, sessions, &source.id))
                        }
                        _ => None,
                    };
                    let Some(from) = from.filter(|from| map.nodes.contains(from)) else {
                        continue;
                    };
                    let details =
                        json!({"origin":"confirmed","recap":recap.headline,"source_id":source.id});
                    map.node(
                        &finding,
                        Kind::Finding,
                        &item.text,
                        &id,
                        at,
                        json!({"recap":recap.headline}),
                    );
                    map.link(&from, &finding, "referenced_by", at, details);
                }
            }
        }
        Ok(())
    }

    async fn map_publications(&self, map: &mut Map<'_>, files: &Files) -> Result<()> {
        // Re-read selection and purpose: they can change without rewriting
        // the compatibility edge. A rejected candidate is not paper evidence.
        let rows = sqlx::query("SELECT b.id,b.source_kind,b.source_id,b.revision_id,b.item_id,
            b.selection_state,b.purpose,b.created_at,r.revision_number,p.id AS paper,p.title,i.title AS item,i.metadata_json AS item_meta,c.id AS claim_id,c.title AS claim_title
            FROM evidence_bindings b JOIN publication_revisions r ON r.id=b.revision_id
            JOIN publications p ON p.id=r.publication_id LEFT JOIN publication_items i ON i.id=b.item_id
            LEFT JOIN publication_items c ON c.id=b.supported_claim_item_id AND c.revision_id=r.id AND c.kind='claim'
            WHERE p.project_id=? ORDER BY b.created_at,b.id")
            .bind(map.project).fetch_all(&self.pool).await?;
        let existing: HashMap<_, _> = map
            .graph
            .edges
            .iter()
            .enumerate()
            .map(|(i, e)| (e.id.clone(), i))
            .collect();
        let mut rejected = HashSet::new();
        for row in rows {
            let binding: String = row.try_get("id")?;
            let edge_id = format!("publication-evidence:{binding}");
            let selection: String = row.try_get("selection_state")?;
            if selection == "rejected" {
                rejected.insert(edge_id);
                continue;
            }
            let paper: String = row.try_get("paper")?;
            let from = format!("publication:{paper}");
            let at = row.try_get("created_at")?;
            map.node(
                &from,
                Kind::Paper,
                row.try_get("title")?,
                &paper,
                at,
                json!({"projection":"publication"}),
            );
            let source: String = row.try_get("source_id")?;
            let kind: String = row.try_get("source_kind")?;
            let relation = if selection == "selected" {
                "uses_evidence"
            } else {
                "candidate_evidence"
            };
            let mut data = json!({"origin":"recorded","binding_id":binding,"selection":selection,
                "revision_id":row.try_get::<String,_>("revision_id")?,
                "revision_number":row.try_get::<i64,_>("revision_number")?,"item_id":row.try_get::<Option<String>,_>("item_id")?,
                "item":row.try_get::<Option<String>,_>("item")?,"purpose":row.try_get::<String,_>("purpose")?,
                "source_kind":kind,"source_id":source});
            // How far the figure's derivation went when the paper's page
            // last checked it. Read here as it was kept, never graded: a file
            // that is only a candidate was not what was checked.
            let derivation = row
                .try_get::<Option<String>, _>("item_meta")?
                .filter(|_| selection == "selected" && kind == "artifact_version")
                .and_then(|meta| serde_json::from_str::<Value>(&meta).ok())
                .map(|meta| meta["derivation"].clone());
            if let Some((derivation, level)) = derivation
                .as_ref()
                .and_then(|derivation| Some((derivation, derivation["level"].as_str()?)))
            {
                let listed = |key: &str| {
                    derivation[key]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                };
                data["derivation_level"] = json!(level);
                data["derivation_gaps"] = json!(listed("gaps")
                    .iter()
                    .filter(|gap| gap["by"] != "assistant")
                    .count());
                // Checked for other files once the figure was made again.
                data["derivation_of_this_file"] = json!(listed("targets")
                    .iter()
                    .any(|target| target["version_id"] == source.as_str()));
            }
            let target = if let Some(&index) = existing.get(&edge_id) {
                let edge = &mut map.graph.edges[index];
                edge.metadata_json = data.to_string();
                edge.relation = relation.to_owned();
                edge.target_id.clone()
            } else {
                let to = match kind.as_str() {
                    "artifact_version" => files.versions.get(&source).cloned(),
                    "run" => Some(run_node_id(&source)),
                    "execution_log" => Some(format!("execution:{source}")),
                    _ => None,
                };
                let Some(target) = to.filter(|id| map.nodes.contains(id)) else {
                    continue;
                };
                let mut edge = ResearchEdge::new(edge_id, map.project, &from, &target, relation)?;
                edge.metadata_json = data.to_string();
                edge.created_at = at;
                map.graph.edges.push(edge);
                target
            };
            if let Some(id) = row
                .try_get::<Option<String>, _>("claim_id")?
                .filter(|_| selection == "selected")
            {
                let claim = format!("claim:{id}");
                map.node(
                    &claim,
                    Kind::Claim,
                    row.try_get("claim_title")?,
                    &id,
                    at,
                    json!({"paper":paper}),
                );
                map.link(&target, &claim, "supports", at, data);
                map.link(&claim, &from, "appears_in", at, json!({}));
            }
        }
        map.graph.edges.retain(|e| !rejected.contains(&e.id));
        Ok(())
    }

    async fn map_archives(
        &self,
        map: &mut Map<'_>,
        files: &Files,
        sessions: &HashMap<String, Session>,
    ) -> Result<()> {
        // Drafts never contribute even if the model requested confirmation.
        let rows = sqlx::query("SELECT a.id,a.frame_id,a.frozen_at,a.record_json FROM research_archives a
            JOIN frames f ON f.id=a.frame_id AND f.project_id=a.project_id
            WHERE a.project_id=? AND f.exploration_id IS NULL AND a.frozen_at IS NOT NULL ORDER BY a.frozen_at,a.id")
            .bind(map.project).fetch_all(&self.pool).await?;
        for row in rows {
            let archive: wisp_dto::ResearchArchive =
                serde_json::from_str(row.try_get("record_json")?)?;
            if archive.knowledge.is_empty() {
                continue;
            }
            let frame = row.try_get("frame_id")?;
            let session = session_node(map, sessions, frame);
            let at = row.try_get("frozen_at")?;
            let archive_id: String = row.try_get("id")?;
            for (i, item) in archive.knowledge.into_iter().enumerate() {
                let base = format!("archive:{archive_id}:{i}");
                let data = json!({"origin":"confirmed","archive":archive.title,"frame":frame});
                let finding = format!("{base}:finding");
                map.node(
                    &finding,
                    Kind::Finding,
                    &item.finding,
                    frame,
                    at,
                    data.clone(),
                );
                map.link(&session, &finding, "reports", at, data.clone());
                for (kind, text, relation) in [
                    (Kind::Question, item.question, "addresses"),
                    (Kind::Hypothesis, item.hypothesis, "examines"),
                    (Kind::Claim, item.claim, "supports"),
                ] {
                    if text.is_empty() {
                        continue;
                    }
                    let id = format!("{base}:{}", kind.as_str());
                    map.node(&id, kind, &text, frame, at, data.clone());
                    map.link(&finding, &id, relation, at, data.clone());
                }
                if let Some(file) = archive.files.iter().find(|f| f.path == item.evidence_path) {
                    // Never transfer an old finding to new content at the same path.
                    let matched = files.paths.get(&path_key(&file.path)).and_then(|vs| {
                        vs.iter()
                            .rev()
                            .find(|v| v.checksum.as_ref() == Some(&file.checksum) && v.at <= at)
                    });
                    let evidence = if let Some(v) = matched {
                        v.node.clone()
                    } else {
                        let id = format!("{base}:file");
                        map.node(&id,Kind::Artifact,&file.path,frame,at,json!({"archive":archive.title,"sha256":file.checksum,"action":file.action}));
                        id
                    };
                    map.link(&evidence,&finding,"supports",at,json!({"origin":"confirmed","archive":archive.title,"sha256":file.checksum,"path":file.path,"version":matched.map(|v|&v.id)}));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    async fn file(store: &Store, id: &str, path: &str, hash: &str) -> String {
        store
            .save_artifact_version(&ArtifactVersionDraft {
                artifact_id: id.into(),
                version_id: None,
                project_id: "p".into(),
                root_frame_id: "f".into(),
                filename: path.rsplit('/').next().unwrap().into(),
                storage_path: path.into(),
                logical_key: Some(format!("path:{path}")),
                checksum: Some(hash.repeat(64)),
                content_type: "text/csv".into(),
                size_bytes: Some(1),
                producing_run_id: None,
                env_snapshot_hash: None,
                materialization: ArtifactMaterialization::Reference,
                capture_timing: ArtifactCaptureTiming::AtCreation,
            })
            .await
            .unwrap()
    }

    async fn fixture(dir: &std::path::Path) -> Store {
        let store = Store::open(&dir.join("graph.sqlite")).await.unwrap();
        store.create_project("p", "Project", "").await.unwrap();
        store
            .create_frame("f", "p", "agent", "model")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn projects_lineage_without_mutating_saved_graph_or_duplicating_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture(dir.path()).await;
        let input = file(&store, "a", "data/a.csv", "a").await;
        let output = file(&store, "b", "b.csv", "b").await;
        let mut run = RunRecord::new("r", "p", "local", "Compute", "command");
        run.frame_id = Some("f".into());
        store.create_run(&run).await.unwrap();
        store
            .save_run_input(&RunInput {
                id: "i".into(),
                run_id: "r".into(),
                artifact_version_id: Some(input.clone()),
                external_resource_id: None,
                source_ref: "data/a.csv".into(),
                role: "data".into(),
                required: true,
                basis: LineageBasis::Declared,
                confidence: LineageConfidence::Exact,
                created_at: 1,
            })
            .await
            .unwrap();
        store
            .save_external_resource(&ExternalResource {
                id: "resource".into(),
                project_id: "p".into(),
                kind: "reference".into(),
                uri: "ssh://private-path".into(),
                version: None,
                checksum: None,
                size_bytes: None,
                license: None,
                visibility: "restricted".into(),
                access_instructions: Some("private-instructions".into()),
                accessed_at: None,
                created_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        store
            .save_run_input(&RunInput {
                id: "external".into(),
                run_id: "r".into(),
                artifact_version_id: None,
                external_resource_id: Some("resource".into()),
                source_ref: "private-path".into(),
                role: "annotation".into(),
                required: true,
                basis: LineageBasis::Declared,
                confidence: LineageConfidence::Exact,
                created_at: 1,
            })
            .await
            .unwrap();
        store
            .save_run_output(&RunOutput {
                id: "o".into(),
                run_id: "r".into(),
                artifact_version_id: output.clone(),
                role: "table".into(),
                logical_output_key: "path:b.csv".into(),
                source_path: "b.csv".into(),
                created_at: 2,
            })
            .await
            .unwrap();
        store
            .save_artifact_dependency(
                "dep",
                &output,
                &input,
                None,
                LineageBasis::Declared,
                LineageConfidence::Exact,
            )
            .await
            .unwrap();
        let scope = StateScope::mainline("p");
        let view = store.research_map_in_scope(&scope).await.unwrap();
        assert!(!serde_json::to_string(&view).unwrap().contains("private-"));
        assert!(view.edges.iter().any(|e| e
            .source_id
            .starts_with("publication-source:external_resource:")
            && e.target_id == "run:r"));
        for (a, b, rel) in [
            ("session:f", "run:r", "ran"),
            ("artifact:a", "run:r", "input_to"),
            ("artifact:a", "artifact:b", "contributed_to"),
            ("run:r", "artifact:b", "produced"),
        ] {
            assert!(
                view.edges
                    .iter()
                    .any(|e| e.source_id == a && e.target_id == b && e.relation == rel),
                "{rel}"
            );
        }
        assert!(store.research_graph("p").await.unwrap().edges.is_empty());
        store
            .save_run_artifact_link("l", "r", "b", "table")
            .await
            .unwrap();
        let view = store.research_map_in_scope(&scope).await.unwrap();
        let outputs = view
            .edges
            .iter()
            .filter(|e| e.relation == "produced")
            .collect::<Vec<_>>();
        assert_eq!(outputs.len(), 1);
        assert_eq!(metadata(&outputs[0].metadata_json)["version"], output);
        assert!(store
            .research_map_in_scope(&StateScope::exploration("p", "other"))
            .await
            .unwrap()
            .nodes
            .is_empty());
        store
            .create_publication("paper", "p", "Results", "")
            .await
            .unwrap();
        store
            .create_publication_revision("rev", "paper", None, "v1")
            .await
            .unwrap();
        store
            .save_publication_item(&PublicationItem {
                id: "claim".into(),
                revision_id: "rev".into(),
                parent_item_id: None,
                kind: PublicationItemKind::Claim,
                title: "A conclusion".into(),
                content: String::new(),
                ordinal: 0,
                metadata_json: "{}".into(),
                created_at: 1,
                updated_at: 1,
            })
            .await
            .unwrap();
        store
            .save_research_node(
                &ResearchNode::new("dataset", "p", Kind::DataAsset, "Data").unwrap(),
            )
            .await
            .unwrap();
        let mut recap = wisp_dto::ResearchRecap {
            day_start: 1,
            headline: "Results".into(),
            status: "draft".into(),
            findings: vec![wisp_dto::ResearchRecapItem {
                text: "Observation".into(),
                refs: vec![0, 1, 2, 3],
            }],
            sources: vec![
                wisp_dto::ResearchRecapSource {
                    kind: "artifact".into(),
                    id: output.clone(),
                    title: "b.csv".into(),
                },
                wisp_dto::ResearchRecapSource {
                    kind: "record".into(),
                    id: "dataset".into(),
                    title: "Data".into(),
                },
                wisp_dto::ResearchRecapSource {
                    kind: "record".into(),
                    id: "publication:paper".into(),
                    title: "Paper".into(),
                },
                wisp_dto::ResearchRecapSource {
                    kind: "record".into(),
                    id: "missing".into(),
                    title: "Data".into(),
                },
            ],
            ..Default::default()
        };
        store.save_research_recap("p", &recap, false).await.unwrap();
        assert!(!store
            .research_map_in_scope(&scope)
            .await
            .unwrap()
            .nodes
            .iter()
            .any(|n| n.kind == Kind::Finding));
        recap.status = "confirmed".into();
        store.save_research_recap("p", &recap, true).await.unwrap();
        store
            .save_evidence_binding(&EvidenceBindingDraft {
                id: "ev".into(),
                revision_id: "rev".into(),
                item_id: None,
                source_kind: EvidenceSourceKind::ArtifactVersion,
                source_id: output,
                purpose: "Main figure".into(),
                supported_claim_item_id: Some("claim".into()),
                selection_state: EvidenceSelectionState::Selected,
                visibility: EvidenceVisibility::Private,
            })
            .await
            .unwrap();
        let view = store.research_map_in_scope(&scope).await.unwrap();
        let references: HashSet<_> = view
            .edges
            .iter()
            .filter(|e| e.relation == "referenced_by")
            .map(|e| e.source_id.as_str())
            .collect();
        assert_eq!(
            references,
            HashSet::from(["artifact:b", "dataset", "publication:paper"])
        );
        assert!(view
            .edges
            .iter()
            .any(|e| e.source_id == "artifact:b" && e.target_id == "claim:claim"));
        assert!(view.edges.iter().any(|e| e.relation == "uses_evidence"
            && metadata(&e.metadata_json)["purpose"] == "Main figure"));
        store
            .update_evidence_binding_selection(
                "ev",
                EvidenceSelectionState::Rejected,
                EvidenceVisibility::Private,
            )
            .await
            .unwrap();
        assert!(!store
            .research_map_in_scope(&scope)
            .await
            .unwrap()
            .edges
            .iter()
            .any(|e| e.relation == "uses_evidence"));
    }

    #[tokio::test]
    async fn a_figure_the_paper_uses_says_how_far_its_derivation_went() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture(dir.path()).await;
        let old = file(&store, "fig", "figures/a.png", "a").await;
        let figure = file(&store, "fig", "figures/a.png", "b").await;
        let other = file(&store, "tab", "results/t.csv", "c").await;
        store
            .create_publication("paper", "p", "Results", "")
            .await
            .unwrap();
        store
            .create_publication_revision("rev", "paper", None, "v1")
            .await
            .unwrap();
        let item = |id: &str, title: &str, ordinal: i64, metadata: Value| PublicationItem {
            id: id.into(),
            revision_id: "rev".into(),
            parent_item_id: None,
            kind: PublicationItemKind::Figure,
            title: title.into(),
            content: String::new(),
            ordinal,
            metadata_json: metadata.to_string(),
            created_at: 1,
            updated_at: 1,
        };
        // Checked for the file the paper has, with one gap of the records and
        // one doubt of the assistant, which is not counted.
        let checked = json!({ "derivation": {
            "schema": 1, "level": "last_step", "checked_at": 5,
            "targets": [{ "version_id": figure, "path": "figures/a.png" }],
            "gaps": [
                { "code": "input_unexplained", "subject": "data/a.csv", "by": "checker" },
                { "code": "open_point", "subject": "n per group?", "by": "assistant" },
            ],
        }});
        // Checked before the figure was made again.
        let stale = json!({ "derivation": {
            "schema": 1, "level": "closed", "checked_at": 5, "gaps": [],
            "targets": [{ "version_id": "an earlier version", "path": "results/t.csv" }],
        }});
        for item in [
            item("f1", "Figure 1", 0, checked),
            item("t1", "Table 1", 1, stale),
            item("f2", "Figure 2", 2, json!({})),
        ] {
            store.save_publication_item(&item).await.unwrap();
        }
        let bind = |id: &str, item: &str, source: &str, selection| EvidenceBindingDraft {
            id: id.into(),
            revision_id: "rev".into(),
            item_id: Some(item.into()),
            source_kind: EvidenceSourceKind::ArtifactVersion,
            source_id: source.into(),
            purpose: String::new(),
            supported_claim_item_id: None,
            selection_state: selection,
            visibility: EvidenceVisibility::Private,
        };
        for binding in [
            bind("used", "f1", &figure, EvidenceSelectionState::Selected),
            // Only a candidate: it is not what was checked.
            bind("maybe", "f1", &old, EvidenceSelectionState::Candidate),
            bind("table", "t1", &other, EvidenceSelectionState::Selected),
            bind("unchecked", "f2", &other, EvidenceSelectionState::Selected),
        ] {
            store.save_evidence_binding(&binding).await.unwrap();
        }

        let view = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        let of = |binding: &str| {
            let edge = view
                .edges
                .iter()
                .find(|edge| metadata(&edge.metadata_json)["binding_id"] == binding)
                .unwrap_or_else(|| panic!("no relation for {binding}"));
            metadata(&edge.metadata_json)
        };
        let used = of("used");
        assert_eq!(used["derivation_level"], "last_step");
        assert_eq!(used["derivation_gaps"], 1);
        assert_eq!(used["derivation_of_this_file"], true);
        assert_eq!(used["origin"], "recorded");
        // A later version repeats this relation with the same date, so the
        // version is what tells the two apart.
        assert_eq!(used["revision_number"], 1);
        let table = of("table");
        assert_eq!(table["derivation_level"], "closed");
        assert_eq!(table["derivation_gaps"], 0);
        assert_eq!(table["derivation_of_this_file"], false);
        for binding in ["maybe", "unchecked"] {
            assert!(of(binding).get("derivation_level").is_none(), "{binding}");
        }
        // Read as it was kept: nothing of it enters the saved graph.
        assert!(store
            .research_graph("p")
            .await
            .unwrap()
            .edges
            .iter()
            .all(|edge| !edge.metadata_json.contains("derivation_")));
    }

    #[tokio::test]
    async fn imported_session_ownership_is_distinct_from_execution_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture(dir.path()).await;
        store
            .record_codex_import("external", "f", "private-transcript")
            .await
            .unwrap();
        file(&store, "a", "data/a.csv", "a").await;
        file(&store, "b", "out.csv", "b").await;
        let legacy = file(&store, "c", "legacy.csv", "c").await;
        let mut asset = ResearchNode::new("data", "p", Kind::DataAsset, "Data").unwrap();
        asset.ref_id = Some("data/a.csv".into());
        store.save_research_node(&asset).await.unwrap();
        for (cell, id, hash) in [
            (1, "ok", "b"),
            (2, "wrong", "c"),
            (3, "early", ""),
            (4, "legacy", ""),
        ] {
            store
                .insert_execution_log(&ExecLog {
                    id: id.into(),
                    frame_id: "f".into(),
                    cell_index: cell,
                    tool: "python".into(),
                    language: "python".into(),
                    source: "private-source".into(),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_status: "ok".into(),
                    wall_s: None,
                    files_written: if hash.is_empty() {
                        vec!["out.csv".into(), "legacy.csv".into()]
                    } else {
                        vec!["out.csv".into()]
                    },
                    files_read: vec!["data/a.csv".into()],
                    env_hash: None,
                })
                .await
                .unwrap();
            if !hash.is_empty() {
                store
                    .record_execution_outputs(
                        id,
                        &[ExecutionFile {
                            path: "out.csv".into(),
                            sha256: hash.repeat(64),
                            size_bytes: 1,
                        }],
                    )
                    .await
                    .unwrap();
                store
                    .record_execution_inputs(
                        id,
                        &[ExecutionFile {
                            path: "data/a.csv".into(),
                            sha256: "a".repeat(64),
                            size_bytes: 1,
                        }],
                    )
                    .await
                    .unwrap();
            }
        }
        sqlx::query("UPDATE artifact_versions SET created_at=1000 WHERE id=?")
            .bind(legacy)
            .execute(&store.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE execution_log SET created_at=CASE id WHEN 'early' THEN 990 WHEN 'legacy' THEN 999 ELSE 1010 END")
            .execute(&store.pool).await.unwrap();
        let view = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        assert!(!serde_json::to_string(&view).unwrap().contains("private-"));
        assert!(view
            .nodes
            .iter()
            .any(|n| n.kind == Kind::Session && metadata(&n.metadata_json)["imported"] == true));
        assert!(view.edges.iter().any(|e| e.source_id == "session:f"
            && e.target_id == "artifact:b"
            && e.relation == "registered"));
        for (from, to, origin) in [
            ("data", "artifact:a", "inferred"),
            ("artifact:a", "execution:ok", "checksum"),
            ("execution:ok", "artifact:b", "checksum"),
            ("execution:legacy", "artifact:c", "inferred"),
        ] {
            assert!(
                view.edges.iter().any(|e| e.source_id == from
                    && e.target_id == to
                    && metadata(&e.metadata_json)["origin"] == origin),
                "{from} -> {to}"
            );
        }
        // The exact version match beats both later unmeasured writes. For a
        // version with no measured match, only the latest writer is plausible.
        assert_eq!(
            view.edges
                .iter()
                .filter(|e| e.relation == "produced")
                .count(),
            2
        );
    }
    #[tokio::test]
    async fn transfer_needs_success_source_and_complete_destination() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture(dir.path()).await;
        let mut asset = ResearchNode::new("a", "p", Kind::DataAsset, "Sample").unwrap();
        asset.ref_id = Some("remote/unit/counts.rds".into());
        asset.metadata_json = json!({"source":"ssh:unit:/data/counts.rds"}).to_string();
        store.save_research_node(&asset).await.unwrap();
        let good = r"download ssh:unit:/data/counts.rds -> local:D:\project\remote\unit\counts.rds";
        for (id, cmd) in [
            ("good", good.to_string()),
            ("wrong", good.replace("ssh:unit", "ssh:other")),
            ("short", good.replace(r"remote\unit", "other")),
            ("failed", good.to_string()),
        ] {
            let mut run = RunRecord::new(id, "p", "ssh:unit", "Download", "file_transfer");
            run.command = Some(cmd);
            run.status = if id == "failed" {
                RunStatus::Failed
            } else {
                RunStatus::Succeeded
            };
            store.create_run(&run).await.unwrap();
        }
        let graph = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        let links: Vec<_> = graph
            .edges
            .iter()
            .filter(|e| e.relation == "downloaded")
            .collect();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].source_id, "run:good");
        assert_eq!(links[0].target_id, "a");
        assert_eq!(metadata(&links[0].metadata_json)["origin"], "inferred");
        assert!(!links[0].metadata_json.contains("project"));
    }

    #[tokio::test]
    async fn versions_do_not_drift_to_a_later_edit_in_the_same_minute() {
        let dir = tempfile::tempdir().unwrap();
        let store = fixture(dir.path()).await;
        let v1 = file(&store, "a", "script.R", "a").await;
        let v2 = file(&store, "a", "script.R", "b").await;
        for (version, time) in [(&v1, 105), (&v2, 125)] {
            sqlx::query("UPDATE artifact_versions SET created_at=? WHERE id=?")
                .bind(time)
                .bind(version)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        for (id, at) in [("first", 100), ("edit", 120), ("later", 140)] {
            store
                .insert_execution_log(&ExecLog {
                    id: id.into(),
                    frame_id: "f".into(),
                    cell_index: at,
                    tool: "write".into(),
                    language: "text".into(),
                    source: "script.R".into(),
                    stdout: String::new(),
                    stderr: String::new(),
                    exit_status: "ok".into(),
                    wall_s: None,
                    files_written: vec!["script.R".into()],
                    files_read: vec![],
                    env_hash: None,
                })
                .await
                .unwrap();
            sqlx::query("UPDATE execution_log SET created_at=? WHERE id=?")
                .bind(at)
                .bind(id)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        let view = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        let produced: Vec<_> = view
            .edges
            .iter()
            .filter(|e| e.relation == "produced")
            .map(|e| {
                (
                    e.source_id.as_str(),
                    metadata(&e.metadata_json)["version"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect();
        assert_eq!(
            produced,
            vec![("execution:first", v1), ("execution:edit", v2)]
        );
    }

    #[tokio::test]
    async fn registered_rds_reaches_unregistered_results_across_r_and_python() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = fixture(root).await;
        store
            .create_project("p", "Project", root.to_str().unwrap())
            .await
            .unwrap();
        for folder in ["raw", "results", "scripts/xy", "scripts/mask"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for sample in ["a", "b"] {
            let mut asset = ResearchNode::new(sample, "p", Kind::DataAsset, sample).unwrap();
            asset.ref_id = Some(format!("raw/{sample}.rds"));
            store.save_research_node(&asset).await.unwrap();
            for folder in ["raw", "results"] {
                std::fs::write(root.join(format!("{folder}/{sample}.rds")), "fixture").unwrap();
            }
        }
        for name in ["counts.csv", "before.png", "after.png"] {
            std::fs::write(root.join(name), "fixture").unwrap();
        }
        std::fs::write(
            root.join("scripts/common.R"),
            r#"samples <- c("a","b")
dest <- function(s) file.path("results",paste0(s,".rds"))
export <- function(x,name) fwrite(x,file=paste0(name,".csv"))
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/xy/run.R"),
            r#"source("scripts/common.R")
for (s in samples) {
  obj <- readRDS(file.path("raw",paste0(s,".rds")))
  saveRDS(obj,dest(s))
  check <- readRDS(dest(s))
}
file.create("executed")
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/mask/run.r"),
            r#"source("scripts/common.R")
load_one <- function(s) readRDS(dest(s))
z <- lapply(samples,load_one)
export(z,"counts")
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("scripts/plot.py"),
            r#"fig.savefig('before.png')
table=pd.read_csv('counts.csv')
fig.savefig('after.png')
"#,
        )
        .unwrap();
        let mut msg = wisp_llm::Message::assistant("");
        msg.tool_calls.push(serde_json::from_value(json!({"id":"call","type":"function","function":{"name":"shell","arguments":json!({"command":"Rscript scripts/xy/run.R"}).to_string()}})).unwrap());
        store.append_message("f", 1, &msg).await.unwrap();
        let scope = StateScope::mainline("p");
        let view = store.research_map_in_scope(&scope).await.unwrap();
        let xy = "script:scripts/xy/run.R";
        let mask = "script:scripts/mask/run.r";
        let plot = "script:scripts/plot.py";
        let edge = |from: &str, to: &str, rel: &str| {
            let edge = view
                .edges
                .iter()
                .find(|e| e.source_id == from && e.target_id == to && e.relation == rel)
                .unwrap_or_else(|| panic!("missing {from} {rel} {to}"));
            let data = metadata(&edge.metadata_json);
            assert_eq!(data["origin"], "inferred");
            data
        };
        for sample in ["a", "b"] {
            let output = format!("workspace:results/{sample}.rds");
            assert_eq!(edge(sample, xy, "script_reads")["line"], 3);
            assert_eq!(
                edge(xy, &output, "script_writes")["input_ids"],
                json!([sample])
            );
            assert_eq!(edge(&output, mask, "script_reads")["call_line"], 3);
            assert!(!view
                .edges
                .iter()
                .any(|e| e.source_id == output && e.target_id == xy));
        }
        let data = edge(mask, "workspace:counts.csv", "script_writes");
        assert_eq!(
            data["input_ids"],
            json!(["workspace:results/a.rds", "workspace:results/b.rds"])
        );
        assert_eq!(data["script"], "scripts/common.R");
        assert_eq!(data["line"], 3);
        assert_eq!(data["call_line"], 4);
        edge("session:f", xy, "script_reference");
        edge("workspace:counts.csv", plot, "script_reads");
        edge(plot, "workspace:after.png", "script_writes");
        assert!(!view.nodes.iter().any(|n| n.title == "before.png"));
        assert!(!root.join("executed").exists());
        assert!(store.research_graph("p").await.unwrap().edges.is_empty());

        std::fs::write(root.join("scripts/other.py"), "table.to_csv('counts.csv')").unwrap();
        let ambiguous = store.research_map_in_scope(&scope).await.unwrap();
        assert!(!ambiguous
            .nodes
            .iter()
            .any(|n| n.title == "counts.csv" || n.title == "after.png"));
    }

    #[tokio::test]
    async fn imported_plot_follows_real_script_paths_and_never_runs_project_code() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = fixture(root).await;
        store
            .create_project("p", "Project", root.to_str().unwrap())
            .await
            .unwrap();
        for folder in ["analysis/scripts/charts", "data", "figures"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for path in ["data/counts.csv", "data/values.npz", "figures/panel.png"] {
            std::fs::write(root.join(path), "test").unwrap();
        }
        let folder = root.join("analysis/scripts/charts");
        std::fs::write(
            folder.join("shared.py"),
            r#"from pathlib import Path
DATA=Path("data")
FIG=Path("figures")
def load_values():
    return np.load(DATA / "values.npz")
"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("prepare.py"),
            r#"from shared import *
raw=pd.read_csv(DATA / 'counts.csv')
np.savez_compressed(DATA / 'values.npz', x=raw)
"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("draw.py"),
            r#"from shared import *
def emit(fig, name):
    output=FIG/(name+'.png')
    fig.savefig(output)
x=load_values()
emit(fig,'panel')
raise RuntimeError("never run this")
"#,
        )
        .unwrap();
        file(&store, "plot", "figures/panel.png", "a").await;
        let mut msg = wisp_llm::Message::assistant("");
        msg.tool_calls.push(serde_json::from_value(json!({"id":"call","type":"function","function":{"name":"exec","arguments":json!({"input":"run('draw.py')","secret":"private-tool-argument"}).to_string()}})).unwrap());
        store.append_message("f", 1, &msg).await.unwrap();
        let view = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        let draw = "script:analysis/scripts/charts/draw.py";
        let prepare = "script:analysis/scripts/charts/prepare.py";
        for (source, target, rel) in [
            ("workspace:data/counts.csv", prepare, "script_reads"),
            (prepare, "workspace:data/values.npz", "script_writes"),
            ("workspace:data/values.npz", draw, "script_reads"),
            (draw, "artifact:plot", "script_writes"),
            ("session:f", draw, "script_reference"),
        ] {
            assert!(
                view.edges.iter().any(|e| e.source_id == source
                    && e.target_id == target
                    && e.relation == rel
                    && metadata(&e.metadata_json)["origin"] == "inferred"),
                "{source} {rel} {target}"
            );
        }
        let edge = view
            .edges
            .iter()
            .find(|e| e.target_id == "artifact:plot" && e.relation == "script_writes")
            .unwrap();
        assert_eq!(metadata(&edge.metadata_json)["line"], 4);
        assert_eq!(metadata(&edge.metadata_json)["call_line"], 6);
        assert!(!serde_json::to_string(&view)
            .unwrap()
            .contains("private-tool-argument"));
        assert!(store.research_graph("p").await.unwrap().edges.is_empty());
        assert!(store
            .research_map_in_scope(&StateScope::exploration("p", "other"))
            .await
            .unwrap()
            .nodes
            .is_empty());
        std::fs::write(folder.join("second.py"), "fig.savefig('figures/panel.png')").unwrap();
        let ambiguous = store
            .research_map_in_scope(&StateScope::mainline("p"))
            .await
            .unwrap();
        assert!(!ambiguous
            .edges
            .iter()
            .any(|e| e.relation == "script_writes"));
    }
}
