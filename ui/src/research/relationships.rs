//! The project index and one-hop navigation share the same edge directions.
//! A paper points at evidence in storage, but is downstream of that evidence.
use super::*;
use std::collections::{BTreeMap, HashSet};

pub(crate) fn relation(locale: Locale, name: &str) -> String {
    let key = format!("graph.rel.{name}");
    let label = t(locale, &key);
    if label == key {
        name.to_owned()
    } else {
        label
    }
}

fn link_label(loc: Locale, edge: &ResearchEdge, outgoing: bool) -> String {
    if !outgoing {
        let key = format!("graph.inverse.{}", edge.relation);
        let label = t(loc, &key);
        if label != key {
            return label;
        }
    }
    relation(loc, &edge.relation)
}

fn origin(edge: &ResearchEdge) -> &'static str {
    let data: serde_json::Value = serde_json::from_str(&edge.metadata_json).unwrap_or_default();
    match data["origin"].as_str() {
        Some("inferred") => "graph.origin.inferred",
        Some("checksum") => "graph.origin.checksum",
        Some("confirmed") => "graph.origin.confirmed",
        _ => "graph.origin.recorded",
    }
}

fn direction(edge: &ResearchEdge, outgoing: bool) -> &'static str {
    let downstream = match edge.relation.as_str() {
        "registered" | "ran" | "executed" | "same_path" | "reports" | "script_reference" => {
            return "graph.context"
        }
        "uses_evidence" | "candidate_evidence" | "uses" | "cites" | "based_on" => !outgoing,
        _ => outgoing,
    };
    if downstream {
        "graph.down"
    } else {
        "graph.up"
    }
}

fn activity(title: &str, transfer: bool) -> Option<&'static str> {
    // Presentation only. A title never creates a scientific relationship.
    let lower = title.trim().to_lowercase();
    let starts = |terms: &[&str]| terms.iter().any(|term| lower.starts_with(term));
    if transfer || starts(&["download ", "upload ", "transfer ", "下载", "上传", "传输"]) {
        Some("graph.group.transfer")
    } else if starts(&[
        "md5 ",
        "sha256 ",
        "checksum ",
        "verify checksum",
        "核对校验",
        "校验",
        "计算 md5",
    ]) {
        Some("graph.group.integrity")
    } else if starts(&[
        "probe ",
        "check environment",
        "check packages",
        "检查环境",
        "探测环境",
    ]) {
        Some("graph.group.environment")
    } else if starts(&[
        "list remote ",
        "inspect ",
        "re-inspect ",
        "查看目录",
        "列出目录",
    ]) {
        Some("graph.group.inspection")
    } else {
        None
    }
}

/// A file to open the relationship view on, asked for from another page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Focus {
    /// The exact content a paper has of the file.
    pub version_id: String,
    /// Where the file is in the project folder, when it is there.
    pub path: Option<String>,
    pub name: String,
}

/// Opens the relationship view on a file. Provided by the page that owns both
/// views, so a figure's card can lead there.
#[derive(Clone, Copy)]
pub(crate) struct OpenRelationships(pub Callback<Focus>);

/// The node of `graph` that stands for the file: the one a paper uses at this
/// exact content, else the one at its path. A name alone finds none, as
/// everywhere in this view.
pub(crate) fn node_of(graph: &ResearchGraph, focus: &Focus) -> Option<String> {
    let known = |id: &str| graph.nodes.iter().any(|node| node.id == id);
    let meta = |edge: &ResearchEdge| {
        serde_json::from_str::<serde_json::Value>(&edge.metadata_json).unwrap_or_default()
    };
    let used = graph.edges.iter().find(|edge| {
        matches!(
            edge.relation.as_str(),
            "uses_evidence" | "candidate_evidence"
        ) && meta(edge)["source_id"] == focus.version_id.as_str()
    });
    if let Some(edge) = used.filter(|edge| known(&edge.target_id)) {
        return Some(edge.target_id.clone());
    }
    let path = focus.path.as_deref().filter(|path| !path.is_empty())?;
    for id in [format!("script:{path}"), format!("workspace:{path}")] {
        if known(&id) {
            return Some(id);
        }
    }
    let asset = graph.nodes.iter().find(|node| {
        node.kind == "data_asset"
            && node
                .ref_id
                .as_deref()
                .is_some_and(|at| at == path || at.strip_prefix("path:") == Some(path))
    });
    if let Some(node) = asset {
        return Some(node.id.clone());
    }
    // A file the project made has its path on the relations around it.
    graph.edges.iter().find_map(|edge| {
        if meta(edge)["path"] != path {
            return None;
        }
        let file = match edge.relation.as_str() {
            "produced" | "same_path" | "script_writes" => &edge.target_id,
            "input_to" | "script_reads" => &edge.source_id,
            _ => return None,
        };
        known(file).then(|| file.clone())
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Navigation {
    pub trail: RwSignal<Vec<String>>,
    pub edge: RwSignal<Option<ResearchEdge>>,
}

impl Navigation {
    pub fn new() -> Self {
        Self {
            trail: create_rw_signal(vec![]),
            edge: create_rw_signal(None),
        }
    }
    pub fn reset(self) {
        self.edge.set(None);
        self.trail.set(vec![]);
    }
    pub fn visit(self, id: &str) {
        self.edge.set(None);
        self.trail.update(|ids| ids.push(id.to_owned()));
    }
    pub fn back(self) -> bool {
        if self.edge.get_untracked().is_some() {
            self.edge.set(None);
        } else if !self.trail.with_untracked(Vec::is_empty) {
            self.trail.update(|v| {
                v.pop();
            });
        } else {
            return false;
        }
        true
    }
}

fn matches(n: &ResearchNode, q: &str) -> bool {
    q.is_empty()
        || n.title.to_lowercase().contains(q)
        || n.ref_id
            .as_ref()
            .is_some_and(|id| id.to_lowercase().contains(q))
        || n.metadata_json.to_lowercase().contains(q)
}

pub(crate) fn filtered_canvas(graph: &ResearchGraph, query: &str) -> ResearchGraph {
    let query = query.trim().to_lowercase();
    let found: HashSet<_> = graph
        .nodes
        .iter()
        .filter(|n| matches(n, &query))
        .map(|n| n.id.as_str())
        .collect();
    let mut visible = found.clone();
    let edges = graph
        .edges
        .iter()
        .filter(|e| {
            let keep = found.contains(e.source_id.as_str()) || found.contains(e.target_id.as_str());
            if keep {
                visible.insert(&e.source_id);
                visible.insert(&e.target_id);
            }
            keep
        })
        .cloned()
        .collect();
    ResearchGraph {
        edges,
        nodes: graph
            .nodes
            .iter()
            .filter(|n| visible.contains(n.id.as_str()))
            .cloned()
            .collect(),
    }
}

struct Neighbor<'a> {
    node: &'a ResearchNode,
    edge: &'a ResearchEdge,
    outgoing: bool,
}

// Script edges describe the whole file. When reached via a specific
// input or output, narrow the opposite side to the compatible paths.
fn follows_script_path(previous: Option<&Neighbor<'_>>, next: &Neighbor<'_>) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    let (input, output) = match (previous.edge.relation.as_str(), next.edge.relation.as_str()) {
        ("script_reads", "script_writes") => (previous, next),
        ("script_writes", "script_reads") => (next, previous),
        _ => return true,
    };
    let data: serde_json::Value =
        serde_json::from_str(&output.edge.metadata_json).unwrap_or_default();
    data["input_ids"].as_array().is_none_or(|ids| {
        ids.iter()
            .any(|id| id.as_str() == Some(input.node.id.as_str()))
    })
}

struct Index<'a> {
    adjacent: HashMap<&'a str, Vec<Neighbor<'a>>>,
}

impl<'a> Index<'a> {
    fn new(graph: &'a ResearchGraph) -> Self {
        let nodes: HashMap<_, _> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut adjacent = HashMap::<&str, Vec<Neighbor>>::new();
        for e in &graph.edges {
            if let (Some(&source), Some(&target)) = (
                nodes.get(e.source_id.as_str()),
                nodes.get(e.target_id.as_str()),
            ) {
                adjacent
                    .entry(source.id.as_str())
                    .or_default()
                    .push(Neighbor {
                        node: target,
                        edge: e,
                        outgoing: true,
                    });
                adjacent
                    .entry(target.id.as_str())
                    .or_default()
                    .push(Neighbor {
                        node: source,
                        edge: e,
                        outgoing: false,
                    });
            }
        }
        for links in adjacent.values_mut() {
            links.sort_by_key(|l| direction(l.edge, l.outgoing) == "graph.context");
        }
        Self { adjacent }
    }

    fn links(&self, id: &str) -> &[Neighbor<'a>] {
        self.adjacent.get(id).map(Vec::as_slice).unwrap_or_default()
    }

    fn group(&self, node: &ResearchNode) -> Option<(&'a str, &'a str, &'static str)> {
        if node.kind != "run" {
            return None;
        }
        let owner = self
            .links(&node.id)
            .iter()
            .find(|l| l.edge.relation == "ran" && !l.outgoing);
        let transfer = owner.is_some_and(|l| {
            serde_json::from_str::<serde_json::Value>(&l.edge.metadata_json)
                .is_ok_and(|v| v["kind"] == "file_transfer")
        });
        let kind = activity(&node.title, transfer)?;
        Some((
            owner.map_or("", |l| &l.node.id),
            owner.map_or("", |l| &l.node.title),
            kind,
        ))
    }
}

fn node_kind(loc: Locale, node: &ResearchNode) -> String {
    if node.kind == "session"
        && serde_json::from_str::<serde_json::Value>(&node.metadata_json)
            .is_ok_and(|v| v["imported"] == true)
    {
        t(loc, "graph.label.imported")
    } else {
        t(loc, kind_label_key(&node.kind))
    }
}

/// How far the derivation of a figure the paper uses goes, in the words of the
/// paper's page: the level, what the records lack, and whether that was
/// checked for this file. `None` for a relation that is no paper evidence, or
/// whose figure was never checked.
pub(super) fn derivation(loc: Locale, edge: &ResearchEdge) -> Option<String> {
    let meta = serde_json::from_str::<serde_json::Value>(&edge.metadata_json).ok()?;
    let level = meta["derivation_level"].as_str()?;
    let mut said = vec![t(loc, &format!("publication.derivation.level.{level}")).to_string()];
    said.push(match meta["derivation_gaps"].as_u64().unwrap_or(0) {
        0 => t(loc, "publication.derivation.no_gaps").to_string(),
        gaps => tf(
            loc,
            "publication.derivation.gaps",
            &[("n", &gaps.to_string())],
        ),
    });
    if meta["derivation_of_this_file"] == false {
        said.push(t(loc, "publication.derivation.stale").to_string());
    }
    Some(said.join(" · "))
}

fn link_row(loc: Locale, link: &Neighbor<'_>, nav: Navigation, expand: bool) -> View {
    let edge = link.edge.clone();
    let label = link_label(loc, &edge, link.outgoing);
    let target = link.node.title.clone();
    let id = link.node.id.clone();
    let aria = format!("{label}: {target}");
    let tag = origin(&edge);
    let site = if expand && matches!(edge.relation.as_str(), "script_reads" | "script_writes") {
        serde_json::from_str::<serde_json::Value>(&edge.metadata_json)
            .ok()
            .and_then(|meta| {
                let file = meta["script"].as_str()?.rsplit('/').next()?;
                let line = meta["line"].as_u64()?;
                Some(match meta["call_line"].as_u64() {
                    Some(call) => {
                        format!("{file}:{line} · {} {call}", t(loc, "graph.call_line"))
                    }
                    _ => format!("{file}:{line}"),
                })
            })
    } else {
        None
    };
    let arrow = if link.outgoing {
        "arrow-right"
    } else {
        "arrow-left"
    };
    view!{
        <li class="graph-link-line">
            <button type="button" class="graph-edge-summary" aria-label=aria
                on:click=move |_|nav.edge.set(Some(edge.clone()))>
                <span class="graph-rel">{compose_icon(arrow)}{label}</span>
                <span class="graph-target">{target}
                    {site.map(|location|view!{<small class="graph-note">{location}</small>})}
                    {derivation(loc, &link.edge).map(|said|view!{<small class="graph-note" data-testid="graph-derivation">{said}</small>})}
                </span>
            </button>
            {expand.then(||view!{<small class="graph-origin" data-origin=tag>{t(loc,tag)}</small>})}
            {(!expand && tag=="graph.origin.inferred").then(||view!{<small class="graph-origin" data-origin=tag>{t(loc,tag)}</small>})}
            <button type="button" class="journey-icon" title=t(loc,"graph.open")
                aria-label=format!("{} · {}",t(loc,"graph.open"),link.node.title)
                on:click=move |_|nav.visit(&id)>{compose_icon("chevron-right")}</button>
        </li>
    }.into_view()
}

fn missing_source(node: &ResearchNode, links: &[Neighbor<'_>]) -> bool {
    node.kind == "artifact"
        && !links.iter().any(|l| {
            !l.outgoing && matches!(l.edge.relation.as_str(), "produced" | "script_writes")
        })
}

fn card(loc: Locale, node: &ResearchNode, index: &Index<'_>, nav: Navigation) -> View {
    let links = index.links(&node.id);
    let id = node.id.clone();
    let extra = links.len().saturating_sub(3);
    view! {
        <article class="graph-node" data-node-id=node.id.clone()>
            <button type="button" class="graph-node-title" title=t(loc,"graph.open") on:click=move |_| nav.visit(&id)>
                <span>{node.title.clone()}</span>{compose_icon("chevron-right")}
            </button>
            {(node.kind=="session").then(||view!{<small class="graph-note">{node_kind(loc,node)}</small>})}
            {if missing_source(node,links) {
                view!{<small class="graph-note">{t(loc,"graph.missing")}</small>}.into_view()
            } else if links.is_empty() {
                view!{<small class="graph-note">{t(loc,"graph.none")}</small>}.into_view()
            } else {().into_view()}}
            {(!links.is_empty()).then(||view!{
                <ul class="graph-node-links">{links.iter().take(3).map(|link|link_row(loc,link,nav,false)).collect_view()}</ul>
            })}
            {(extra>0).then(||{
                let id=node.id.clone();
                view!{<button class="journey-link" on:click=move |_|nav.visit(&id)>{format!("{} (+{extra})",t(loc,"graph.open"))}</button>}
            })}
        </article>
    }.into_view()
}

pub(crate) fn list(loc: Locale, graph: &ResearchGraph, nav: Navigation, query: &str) -> View {
    if graph.nodes.is_empty() {
        return empty_graph(loc);
    }
    let index = Index::new(graph);
    let q = query.trim().to_lowercase();
    // Keep results within reach even when the run history fills many screens.
    let mut kinds = shared::KINDS;
    kinds.sort_by_key(|kind| match *kind {
        "artifact" => 0,
        "paper" | "finding" | "claim" => 1,
        "session" | "execution" | "run" => 3,
        _ => 2,
    });
    let sections = kinds.into_iter().filter_map(|kind| {
        let mut active = Vec::new();
        let mut groups = BTreeMap::new();
        for node in graph.nodes.iter().filter(|n| n.kind == kind && matches(n, &q)) {
            if let Some(group) = index.group(node).filter(|_| q.is_empty()) {
                groups.entry(group).or_insert_with(Vec::new).push(node);
            } else { active.push(node); }
        }
        let count = active.len() + groups.values().map(Vec::len).sum::<usize>();
        if count == 0 { return None; }
        Some(view!{
            <section class="control-section">
                <div class="control-section-head"><span>{t(loc,kind_label_key(kind))}</span><span class="control-count">{count}</span></div>
                {active.into_iter().map(|n|card(loc,n,&index,nav)).collect_view()}
                {groups.into_iter().map(|((_,session,category),nodes)|view!{
                    <details class="graph-activity">
                        <summary>{format!("{} ({})",t(loc,category),nodes.len())}
                            <small>{if session.is_empty(){t(loc,"graph.group.unknown")}else{session.to_owned()}}</small>
                        </summary>
                        {nodes.into_iter().map(|n|card(loc,n,&index,nav)).collect_view()}
                    </details>
                }).collect_view()}
            </section>
        })
    }).collect::<Vec<_>>();
    if sections.is_empty() {
        return view! {<p class="graph-note">{t(loc,"graph.empty_search")}</p>}.into_view();
    }
    view! {<div class="research-graph-list" data-testid="research-graph-list">{sections}</div>}
        .into_view()
}

pub(crate) fn focus(
    loc: Locale,
    graph: &ResearchGraph,
    node: &ResearchNode,
    nav: Navigation,
    on_session: Callback<String>,
    on_archive: Callback<String>,
) -> View {
    let index = Index::new(graph);
    let links = index.links(&node.id);
    let previous = nav.trail.with(|ids| {
        let id = ids.iter().rev().nth(1)?;
        links
            .iter()
            .find(|link| node.kind == "script" && link.node.id == *id)
    });
    let visible: Vec<_> = links
        .iter()
        .filter(|link| follows_script_path(previous, link))
        .collect();
    let scope_note = if visible.len() < links.len() {
        "graph.script_filtered"
    } else {
        "graph.script_scope"
    };
    let metadata = metadata_pairs(&node.metadata_json);
    let titles: HashMap<_, _> = graph
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.title.as_str()))
        .collect();
    let trail = nav.trail.with(|ids| {
        ids.iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let title = titles.get(id.as_str())?.to_string();
                Some((i, title, i + 1 == ids.len()))
            })
            .collect::<Vec<_>>()
    });
    let inferred_only = node.kind == "artifact"
        && !missing_source(node, links)
        && !links.iter().any(|l| {
            !l.outgoing
                && l.edge.relation == "produced"
                && origin(l.edge) != "graph.origin.inferred"
        });
    let open = match node.kind.as_str() {
        "session" => node
            .ref_id
            .clone()
            .map(|id| (id, on_session, "journey.open_conversation")),
        "execution" => metadata
            .iter()
            .find(|(k, _)| k == "frame")
            .map(|(_, id)| (id.clone(), on_session, "journey.open_conversation")),
        _ if node.id.starts_with("archive:") => node
            .ref_id
            .clone()
            .map(|id| (id, on_archive, "archive.research_archive")),
        _ => None,
    };
    view!{
        <div class="graph-focus" data-testid="graph-focus">
            {(trail.len()>1).then(||view!{
                <nav class="graph-trail" data-testid="graph-trail" aria-label=t(loc,"graph.trail")>
                    {trail.into_iter().map(|(i,title,last)|view!{
                        <button type="button" disabled=last title=title.clone() on:click=move |_|{
                            nav.edge.set(None);
                            nav.trail.update(|ids|ids.truncate(i+1));
                        }>{title.clone()}</button>
                        {(!last).then(||compose_icon("chevron-right"))}
                    }).collect_view()}
                </nav>
            })}
            <header>
                <div><small>{node_kind(loc,node)}</small><h2>{node.title.clone()}</h2>
                    {matches!(node.kind.as_str(),"data_asset"|"script").then(||node.ref_id.clone().map(|path|view!{<small>{path}</small>}))}
                </div>
                {open.map(|(id,action,key)|view!{<button class="journey-link" on:click=move |_|action.call(id.clone())>{t(loc,key)}</button>})}
            </header>
            {missing_source(node,links).then(||view!{<p class="graph-note">{t(loc,"graph.missing")}</p>})}
            {inferred_only.then(||view!{<p class="graph-note">{t(loc,"graph.source_inferred")}</p>})}
            {(node.kind=="script").then(||view!{<p class="graph-note">{t(loc,scope_note)}</p>})}
            <div class="graph-neighborhood">
                {["graph.up","graph.down","graph.context"].into_iter().map(|key|{
                    let rows=visible.iter().copied().filter(|l|direction(l.edge,l.outgoing)==key).collect::<Vec<_>>();
                    view!{
                        <section data-direction=key>
                            <h3>{t(loc,key)}<small>{rows.len()}</small></h3>
                            {rows.is_empty().then(|| view!{<p class="graph-note">{t(loc,"graph.none")}</p>})}
                            <ul class="graph-node-links">{rows.into_iter().map(|l|link_row(loc,l,nav,true)).collect_view()}</ul>
                        </section>
                    }
                }).collect_view()}
            </div>
            <details class="graph-record"><summary>{t(loc,"graph.details")}</summary>
                {node.ref_id.clone().map(|s|view!{<p>{s}</p>})}
                {metadata.into_iter().map(|(k,v)|view!{<div><b>{k}</b>" "{v}</div>}).collect_view()}
            </details>
        </div>
    }.into_view()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(id: &str, kind: &str) -> ResearchNode {
        ResearchNode {
            id: id.into(),
            title: id.into(),
            kind: kind.into(),
            ref_id: None,
            metadata_json: "{}".into(),
        }
    }
    fn link(from: &str, to: &str, rel: &str) -> ResearchEdge {
        ResearchEdge {
            source_id: from.into(),
            target_id: to.into(),
            relation: rel.into(),
            metadata_json: "{}".into(),
        }
    }

    #[test]
    fn a_file_asked_for_from_another_page_is_found_by_content_then_by_path() {
        let with = |edge: ResearchEdge, metadata: serde_json::Value| ResearchEdge {
            metadata_json: metadata.to_string(),
            ..edge
        };
        let graph = ResearchGraph {
            nodes: vec![
                node("P", "paper"),
                node("artifact:plot", "artifact"),
                node("artifact:table", "artifact"),
                node("execution:e", "execution"),
                node("script:scripts/plot.R", "script"),
                ResearchNode {
                    ref_id: Some("path:data/counts.csv".into()),
                    ..node("counts", "data_asset")
                },
            ],
            edges: vec![
                with(
                    link("P", "artifact:plot", "uses_evidence"),
                    serde_json::json!({ "source_id": "v2" }),
                ),
                with(
                    link("execution:e", "artifact:table", "produced"),
                    serde_json::json!({ "path": "results/fit.csv" }),
                ),
            ],
        };
        let find = |version: &str, path: Option<&str>| {
            node_of(
                &graph,
                &Focus {
                    version_id: version.into(),
                    path: path.map(str::to_owned),
                    name: "x".into(),
                },
            )
        };
        // The content the paper has, wherever the file is now.
        assert_eq!(find("v2", None).as_deref(), Some("artifact:plot"));
        assert_eq!(
            find("v2", Some("elsewhere.png")).as_deref(),
            Some("artifact:plot")
        );
        // By path: a script, registered data, and a file the project made.
        assert_eq!(
            find("", Some("scripts/plot.R")).as_deref(),
            Some("script:scripts/plot.R")
        );
        assert_eq!(find("", Some("data/counts.csv")).as_deref(), Some("counts"));
        assert_eq!(
            find("", Some("results/fit.csv")).as_deref(),
            Some("artifact:table")
        );
        // Another version of the figure, and a name that only looks alike.
        assert_eq!(find("v1", None), None);
        assert_eq!(find("v1", Some("fit.csv")), None);
    }

    #[test]
    fn a_paper_relation_says_how_far_the_figure_is_derived() {
        let used = |metadata: serde_json::Value| ResearchEdge {
            metadata_json: metadata.to_string(),
            ..link("P", "plot", "uses_evidence")
        };
        let checked = used(serde_json::json!({
            "derivation_level": "last_step", "derivation_gaps": 2,
            "derivation_of_this_file": true,
        }));
        assert_eq!(
            derivation(Locale::En, &checked).as_deref(),
            Some("Last step verified · 2 missing")
        );
        let earlier = used(serde_json::json!({
            "derivation_level": "closed", "derivation_gaps": 0,
            "derivation_of_this_file": false,
        }));
        assert_eq!(
            derivation(Locale::Zh, &earlier).as_deref(),
            Some("全链闭合 · 无缺口 · 核查的是这一项之前的文件，不是现在的文件。")
        );
        // A figure nobody checked, and a relation that is no paper evidence.
        assert_eq!(derivation(Locale::En, &used(serde_json::json!({}))), None);
        assert_eq!(derivation(Locale::En, &link("R", "plot", "produced")), None);
    }

    #[test]
    fn file_has_a_producer_and_downstream_paper_but_registration_is_only_context() {
        let graph = ResearchGraph {
            nodes: vec![
                node("S", "session"),
                node("R", "run"),
                node("plot", "artifact"),
                node("P", "paper"),
                node("Q", "decision"),
            ],
            edges: vec![
                link("S", "plot", "registered"),
                link("R", "plot", "produced"),
                link("P", "plot", "uses_evidence"),
                link("Q", "R", "sets_parameter"),
            ],
        };
        let idx = Index::new(&graph);
        let links = idx.links("plot");
        assert_eq!(link_label(Locale::Zh, links[0].edge, false), "生成于");
        assert_eq!(link_label(Locale::Zh, links[1].edge, false), "被论文采用");
        assert_eq!(link_label(Locale::En, links[0].edge, true), "Produced");
        assert_eq!(
            links
                .iter()
                .map(|l| direction(l.edge, l.outgoing))
                .collect::<Vec<_>>(),
            ["graph.up", "graph.down", "graph.context"]
        );
        assert!(!missing_source(&graph.nodes[2], links));
        assert!(missing_source(&graph.nodes[2], &links[1..]));
        let visible = filtered_canvas(&graph, " PLOT ");
        assert_eq!(visible.nodes.len(), 4);
        assert_eq!(visible.edges.len(), 3);
        assert!(filtered_canvas(&graph, "not here").nodes.is_empty());
    }

    #[test]
    fn preparatory_runs_group_by_session_without_labeling_analysis() {
        let graph = ResearchGraph {
            nodes: vec![
                node("first", "session"),
                node("second", "session"),
                node("Download A", "run"),
                node("Download B", "run"),
            ],
            edges: vec![
                link("first", "Download A", "ran"),
                link("second", "Download B", "ran"),
            ],
        };
        let idx = Index::new(&graph);
        assert_ne!(idx.group(&graph.nodes[2]), idx.group(&graph.nodes[3]));
        assert_eq!(activity("MD5 of RDS", false), Some("graph.group.integrity"));
        assert_eq!(
            activity("检查环境与依赖", false),
            Some("graph.group.environment")
        );
        assert_eq!(
            activity("Inspect four objects", false),
            Some("graph.group.inspection")
        );
        assert_eq!(activity("Fit model", false), None);
    }
}
