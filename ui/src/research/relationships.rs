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

/// A figure or table of a paper, as the paper's page knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PaperItem {
    pub publication_id: String,
    pub revision_id: String,
    pub item_id: String,
}

/// Opens the paper's page on the derivation of one of its items. Provided by
/// the page that owns both views, so a file here can lead back to its card.
#[derive(Clone, Copy)]
pub(crate) struct OpenDerivation(pub Callback<PaperItem>);

/// Which records the index lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Filter {
    #[default]
    All,
    /// Files a paper uses.
    Paper,
    /// Files a paper uses whose derivation is not known to be closed.
    Open,
    /// Results that no run, execution or script is known to have written.
    Unsourced,
}

impl Filter {
    const EVERY: [Self; 4] = [Self::All, Self::Paper, Self::Open, Self::Unsourced];

    fn label(self) -> &'static str {
        match self {
            Self::All => "graph.filter.all",
            Self::Paper => "graph.filter.paper",
            Self::Open => "graph.filter.open",
            Self::Unsourced => "graph.filter.unsourced",
        }
    }
}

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
    /// Starts a new path at a record chosen from the index. A script chosen
    /// this way shows everything it reads and writes: no file led to it.
    pub fn select(self, id: &str) {
        self.edge.set(None);
        self.trail.set(vec![id.to_owned()]);
    }
    /// Whether the record is the one whose relationships are shown.
    fn at(self, id: &str) -> bool {
        self.trail
            .with(|ids| ids.last().is_some_and(|last| last == id))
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

/// What the paper's page last found about a figure the paper uses. Read from
/// the relation as it was kept: nothing is checked here.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Checked {
    level: String,
    gaps: u64,
    /// Whether the check was of the file the paper has now.
    current: bool,
}

impl Checked {
    fn of(edge: &ResearchEdge) -> Option<Self> {
        let meta = serde_json::from_str::<serde_json::Value>(&edge.metadata_json).ok()?;
        Some(Self {
            level: meta["derivation_level"].as_str()?.to_owned(),
            gaps: meta["derivation_gaps"].as_u64().unwrap_or(0),
            current: meta["derivation_of_this_file"] != false,
        })
    }

    /// Every step back to the declared starting data holds, for this file.
    fn closed(&self) -> bool {
        self.level == "closed" && self.gaps == 0 && self.current
    }

    fn level(&self, loc: Locale) -> String {
        t(loc, &format!("publication.derivation.level.{}", self.level))
    }

    fn missing(&self, loc: Locale) -> String {
        match self.gaps {
            0 => t(loc, "publication.derivation.no_gaps"),
            gaps => tf(
                loc,
                "publication.derivation.gaps",
                &[("n", &gaps.to_string())],
            ),
        }
    }
}

/// How far the derivation of a figure the paper uses goes, in the words of the
/// paper's page: the level, what the records lack, and whether that was
/// checked for this file. `None` for a relation that is no paper evidence, or
/// whose figure was never checked.
pub(super) fn derivation(loc: Locale, edge: &ResearchEdge) -> Option<String> {
    let checked = Checked::of(edge)?;
    let mut said = vec![checked.level(loc), checked.missing(loc)];
    if !checked.current {
        said.push(t(loc, "publication.derivation.stale"));
    }
    Some(said.join(" · "))
}

/// One paper's use of a record.
struct PaperUse<'a> {
    paper: &'a ResearchNode,
    edge: &'a ResearchEdge,
    /// Whether the paper's page derives it: a file, not a run or a source
    /// outside the project.
    file: bool,
    checked: Option<Checked>,
}

impl PaperUse<'_> {
    fn closed(&self) -> bool {
        self.checked.as_ref().is_some_and(Checked::closed)
    }

    /// A file whose derivation is not known to be closed.
    fn open(&self) -> bool {
        self.file && !self.closed()
    }

    /// The level as the paper's page names it, for a style to hang on.
    fn level_name(&self) -> String {
        self.checked
            .as_ref()
            .map_or("unchecked".into(), |checked| checked.level.clone())
    }

    fn level(&self, loc: Locale) -> String {
        match &self.checked {
            Some(checked) => checked.level(loc),
            None => t(loc, "publication.derivation.unchecked"),
        }
    }

    /// The figure or table on the paper's page that this use belongs to.
    fn item(&self) -> Option<PaperItem> {
        let meta = serde_json::from_str::<serde_json::Value>(&self.edge.metadata_json).ok()?;
        Some(PaperItem {
            publication_id: self.paper.ref_id.clone().filter(|id| !id.is_empty())?,
            revision_id: meta["revision_id"].as_str()?.to_owned(),
            item_id: meta["item_id"].as_str()?.to_owned(),
        })
    }
}

/// The papers that use a record, each with the relation of its latest
/// version. A new version of a paper repeats the relations of the one before.
fn paper_uses<'a>(links: &'a [Neighbor<'a>]) -> Vec<PaperUse<'a>> {
    let meta = |edge: &ResearchEdge| {
        serde_json::from_str::<serde_json::Value>(&edge.metadata_json).unwrap_or_default()
    };
    let version = |edge: &ResearchEdge| meta(edge)["revision_number"].as_i64().unwrap_or(0);
    let mut uses: Vec<PaperUse> = Vec::new();
    for link in links
        .iter()
        .filter(|link| !link.outgoing && link.edge.relation == "uses_evidence")
    {
        let found = PaperUse {
            paper: link.node,
            edge: link.edge,
            file: matches!(
                meta(link.edge)["source_kind"].as_str(),
                None | Some("artifact_version")
            ),
            checked: Checked::of(link.edge),
        };
        match uses.iter_mut().find(|known| known.paper.id == link.node.id) {
            Some(known) if version(known.edge) <= version(link.edge) => *known = found,
            Some(_) => {}
            None => uses.push(found),
        }
    }
    uses
}

fn passes(filter: Filter, node: &ResearchNode, links: &[Neighbor<'_>]) -> bool {
    match filter {
        Filter::All => true,
        Filter::Paper => !paper_uses(links).is_empty(),
        Filter::Open => paper_uses(links).iter().any(PaperUse::open),
        Filter::Unsourced => missing_source(node, links),
    }
}

/// The questions the index can answer at once, each with how many records it
/// leaves. One that leaves none is not offered.
pub(crate) fn filters(loc: Locale, graph: &ResearchGraph, chosen: RwSignal<Filter>) -> View {
    let index = Index::new(graph);
    let chips = Filter::EVERY
        .into_iter()
        .filter_map(|filter| {
            let count = graph
                .nodes
                .iter()
                .filter(|node| passes(filter, node, index.links(&node.id)))
                .count();
            (filter == Filter::All || count > 0 || chosen.get_untracked() == filter).then(|| {
                view! {
                    <button type="button" class="graph-filter" data-filter=filter.label()
                        aria-pressed=move || (chosen.get() == filter).to_string()
                        on:click=move |_| chosen.set(filter)>
                        {t(loc, filter.label())}<span>{count}</span>
                    </button>
                }
            })
        })
        .collect_view();
    view! {
        <div class="graph-filters" role="group" data-testid="graph-filters"
            aria-label=t(loc, "graph.filter.label")>{chips}</div>
    }
    .into_view()
}

fn link_row(loc: Locale, link: &Neighbor<'_>, label: &str, nav: Navigation) -> View {
    let edge = link.edge.clone();
    let target = link.node.title.clone();
    let id = link.node.id.clone();
    let tag = origin(&edge);
    let site = if matches!(edge.relation.as_str(), "script_reads" | "script_writes") {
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
    let checked = Checked::of(&edge);
    // One row, one main action: go on to the record. Why the two are related
    // is a step aside, behind the small button.
    view! {
        <li class="graph-link-line" data-origin=tag>
            <button type="button" class="graph-link-open" title=t(loc, "graph.open")
                aria-label=format!("{} · {}", t(loc, "graph.open"), target)
                on:click=move |_| nav.visit(&id)>
                <span class="graph-target">{target.clone()}</span>
                {site.map(|location| view! { <small class="graph-note">{location}</small> })}
                {derivation(loc, &edge).map(|said| view! {
                    <small class="graph-note" data-testid="graph-derivation"
                        data-closed=checked.as_ref().is_some_and(Checked::closed).to_string()>{said}</small>
                })}
            </button>
            {(tag != "graph.origin.recorded").then(|| view! {
                <small class="graph-origin" data-origin=tag>{t(loc, tag)}</small>
            })}
            <button type="button" class="journey-icon graph-evidence" title=t(loc, "graph.evidence")
                aria-label=format!("{label}: {target}")
                on:click=move |_| nav.edge.set(Some(edge.clone()))>{compose_icon("info")}</button>
        </li>
    }
    .into_view()
}

fn missing_source(node: &ResearchNode, links: &[Neighbor<'_>]) -> bool {
    node.kind == "artifact"
        && !links.iter().any(|l| {
            !l.outgoing && matches!(l.edge.relation.as_str(), "produced" | "script_writes")
        })
}

/// Where a file is, when the records say so: its own reference, or the path
/// on a relation that wrote or read it.
fn path_of(node: &ResearchNode, links: &[Neighbor<'_>]) -> Option<String> {
    match node.kind.as_str() {
        "data_asset" | "script" => node
            .ref_id
            .as_deref()
            .map(|at| at.strip_prefix("path:").unwrap_or(at).to_owned()),
        "artifact" => links.iter().find_map(|link| {
            let about_this_file = match link.edge.relation.as_str() {
                "produced" | "script_writes" => !link.outgoing,
                "input_to" | "script_reads" => link.outgoing,
                "same_path" => true,
                _ => false,
            };
            if !about_this_file {
                return None;
            }
            let meta = serde_json::from_str::<serde_json::Value>(&link.edge.metadata_json).ok()?;
            meta["path"].as_str().map(str::to_owned)
        }),
        _ => None,
    }
}

fn folder(path: &str) -> Option<&str> {
    path.rsplit_once('/')
        .map(|(folder, _)| folder)
        .filter(|folder| !folder.is_empty())
}

/// The kinds in the order research goes: data, the code that reads it, what
/// that code leaves, what was concluded from it, and the paper. The
/// conversations it all happened in come last.
fn flow() -> [&'static str; 12] {
    let mut kinds = shared::KINDS;
    kinds.sort_by_key(|kind| match *kind {
        "data_asset" => 0,
        "script" => 1,
        "run" => 2,
        "execution" => 3,
        "artifact" => 4,
        "finding" => 5,
        "claim" => 6,
        "question" => 7,
        "hypothesis" => 8,
        "decision" => 9,
        "paper" => 10,
        _ => 11,
    });
    kinds
}

/// A section of the index lists its files one by one up to this many. Beyond
/// it, files that share a folder are folded under the folder.
const UNFOLDED: usize = 12;

/// Records of one section shown under one line until it is opened.
struct Fold<'a> {
    title: String,
    note: Option<String>,
    nodes: Vec<&'a ResearchNode>,
}

/// Splits a section into the records listed one by one and those folded:
/// preparatory runs by conversation and kind of work, and the files of a long
/// section by folder. Folding is presentation only.
fn fold<'a>(
    loc: Locale,
    index: &Index<'a>,
    nodes: Vec<&'a ResearchNode>,
) -> (Vec<&'a ResearchNode>, Vec<Fold<'a>>) {
    let long = nodes.len() > UNFOLDED;
    let place = |node: &ResearchNode| {
        if let Some((owner, session, category)) = index.group(node) {
            let session = if session.is_empty() {
                t(loc, "graph.group.unknown")
            } else {
                session.to_owned()
            };
            return Some((owner.to_owned(), t(loc, category), Some(session)));
        }
        let path = path_of(node, index.links(&node.id)).filter(|_| long)?;
        let folder = folder(&path)?;
        Some((String::new(), format!("{folder}/"), None))
    };
    let placed: Vec<_> = nodes.into_iter().map(|node| (node, place(node))).collect();
    let mut sizes = HashMap::<(String, String), usize>::new();
    for (title, owner) in placed
        .iter()
        .filter_map(|(_, place)| place.as_ref().map(|(owner, title, _)| (title, owner)))
    {
        *sizes.entry((title.clone(), owner.clone())).or_default() += 1;
    }
    let mut plain = Vec::new();
    let mut folds = BTreeMap::<(String, String), Fold>::new();
    for (node, place) in placed {
        match place {
            // A folder with one file in it hides nothing worth a line of its own.
            Some((owner, title, note))
                if note.is_some() || sizes[&(title.clone(), owner.clone())] > 1 =>
            {
                folds
                    .entry((title.clone(), owner))
                    .or_insert_with(|| Fold {
                        title,
                        note,
                        nodes: Vec::new(),
                    })
                    .nodes
                    .push(node)
            }
            _ => plain.push(node),
        }
    }
    (plain, folds.into_values().collect())
}

fn imported(node: &ResearchNode) -> bool {
    node.kind == "session"
        && serde_json::from_str::<serde_json::Value>(&node.metadata_json)
            .is_ok_and(|meta| meta["imported"] == true)
}

/// One line of the index: the record, and what needs attention about it.
fn row(loc: Locale, node: &ResearchNode, index: &Index<'_>, nav: Navigation) -> View {
    let links = index.links(&node.id);
    let uses = paper_uses(links);
    // A file two papers use shows the one that still has something open.
    let level = uses
        .iter()
        .find(|used| used.open())
        .or(uses.iter().find(|used| used.file))
        .map(|used| {
            view! {
                <span class="graph-level" data-level=used.level_name()
                    data-closed=used.closed().to_string()>{used.level(loc)}</span>
            }
        });
    let unsourced = missing_source(node, links).then(|| {
        view! {
            <span class="graph-flag" title=t(loc, "graph.missing")>{t(loc, "graph.missing_short")}</span>
        }
    });
    let imported = imported(node)
        .then(|| view! { <span class="graph-flag is-quiet">{node_kind(loc, node)}</span> });
    let (id, shown, current) = (node.id.clone(), node.id.clone(), node.id.clone());
    view! {
        <article class="graph-node" data-node-id=node.id.clone() class:selected=move || nav.at(&shown)>
            <button type="button" class="graph-node-title" title=node.title.clone()
                aria-current=move || nav.at(&current).then_some("true")
                on:click=move |_| nav.select(&id)>
                <span>{node.title.clone()}</span>{level}{unsourced}{imported}
            </button>
        </article>
    }
    .into_view()
}

fn folded(loc: Locale, fold: Fold<'_>, index: &Index<'_>, nav: Navigation) -> View {
    let ids: Vec<String> = fold.nodes.iter().map(|node| node.id.clone()).collect();
    let details = create_node_ref::<html::Details>();
    // A record reached from elsewhere must be seen in the index. Opening is
    // all this does: what the reader opened stays open.
    create_effect(move |_| {
        let inside = nav
            .trail
            .with(|trail| trail.last().is_some_and(|id| ids.contains(id)));
        if let Some(details) = details.get().filter(|_| inside) {
            let _ = details.set_attribute("open", "");
        }
    });
    view! {
        <details class="graph-activity" node_ref=details>
            <summary>{format!("{} ({})", fold.title, fold.nodes.len())}
                {fold.note.map(|note| view! { <small>{note}</small> })}
            </summary>
            {fold.nodes.into_iter().map(|node| row(loc, node, index, nav)).collect_view()}
        </details>
    }
    .into_view()
}

/// The index of the project's records, one line each, in the order research
/// goes. It is drawn for a search and a filter, and not again when another
/// record is chosen, so it keeps its place while the reader follows a chain.
pub(crate) fn list(
    loc: Locale,
    graph: &ResearchGraph,
    nav: Navigation,
    query: &str,
    filter: Filter,
) -> View {
    if graph.nodes.is_empty() {
        return empty_graph(loc);
    }
    let index = Index::new(graph);
    let q = query.trim().to_lowercase();
    let narrowed = !q.is_empty() || filter != Filter::All;
    let sections = flow()
        .into_iter()
        .filter_map(|kind| {
            let nodes: Vec<_> = graph
                .nodes
                .iter()
                .filter(|node| {
                    node.kind == kind
                        && matches(node, &q)
                        && passes(filter, node, index.links(&node.id))
                })
                .collect();
            if nodes.is_empty() {
                return None;
            }
            let count = nodes.len();
            // What was asked for is listed outright.
            let (plain, folds) = if narrowed {
                (nodes, Vec::new())
            } else {
                fold(loc, &index, nodes)
            };
            Some(view! {
                <section class="control-section" data-kind=kind>
                    <div class="control-section-head">
                        <span>{t(loc, kind_label_key(kind))}</span>
                        <span class="control-count">{count}</span>
                    </div>
                    {plain.into_iter().map(|node| row(loc, node, &index, nav)).collect_view()}
                    {folds.into_iter().map(|fold| folded(loc, fold, &index, nav)).collect_view()}
                </section>
            })
        })
        .collect::<Vec<_>>();
    if sections.is_empty() {
        return view! { <p class="graph-note">{t(loc, "graph.empty_search")}</p> }.into_view();
    }
    view! { <div class="research-graph-list" data-testid="research-graph-list">{sections}</div> }
        .into_view()
}

/// Brings the chosen record into sight in the index, which scrolls on its
/// own. Only the index is moved: the page around it never scrolls.
pub(crate) fn reveal_selected() {
    let Some(row) = document()
        .query_selector(".research-graph-list .graph-node.selected")
        .ok()
        .flatten()
    else {
        return;
    };
    let Some(list) = row.closest(".research-graph-list").ok().flatten() else {
        return;
    };
    let (line, pane) = (
        row.get_bounding_client_rect(),
        list.get_bounding_client_rect(),
    );
    // Folded away or not shown at this width.
    if line.height() == 0.0 || (line.top() >= pane.top() && line.bottom() <= pane.bottom()) {
        return;
    }
    let middle = (pane.height() - line.height()) / 2.0;
    list.set_scroll_top(list.scroll_top() + (line.top() - pane.top() - middle) as i32);
}

/// What the detail side says while no record is chosen.
pub(crate) fn pick(loc: Locale) -> View {
    view! { <p class="graph-note graph-pick" data-testid="graph-pick">{t(loc, "graph.pick")}</p> }
        .into_view()
}

/// The relations of one direction, those of a kind under one heading.
fn lane(loc: Locale, key: &'static str, links: Vec<&Neighbor<'_>>, nav: Navigation) -> View {
    let total = links.len();
    let mut kinds: Vec<(String, Vec<&Neighbor<'_>>)> = Vec::new();
    for link in links {
        let label = link_label(loc, link.edge, link.outgoing);
        match kinds.iter_mut().find(|(known, _)| *known == label) {
            Some((_, of_kind)) => of_kind.push(link),
            None => kinds.push((label, vec![link])),
        }
    }
    view! {
        <section data-direction=key>
            <h3>{t(loc, key)}<small>{total}</small></h3>
            {kinds.is_empty().then(|| view! { <p class="graph-note">{t(loc, "graph.none")}</p> })}
            {kinds.into_iter().map(|(label, of_kind)| view! {
                <h4 class="graph-rel-head">{label.clone()}
                    {(of_kind.len() > 1).then(|| format!(" · {}", of_kind.len()))}</h4>
                <ul class="graph-node-links">
                    {of_kind.into_iter().map(|link| link_row(loc, link, &label, nav)).collect_view()}
                </ul>
            }).collect_view()}
        </section>
    }
    .into_view()
}

/// What the paper's page knows about a file the paper uses, with the way
/// back to its card. The level is the one kept there; none is worked out here.
fn paper_use(loc: Locale, used: &PaperUse<'_>, inferred: bool) -> View {
    let title = format!(
        "{} · {}",
        t(loc, "graph.inverse.uses_evidence"),
        used.paper.title
    );
    // A run the paper cites has no derivation to speak of.
    if !used.file {
        return view! {
            <div class="graph-paper-use" data-testid="graph-paper-use"><span>{title}</span></div>
        }
        .into_view();
    }
    let mut notes = vec![match &used.checked {
        Some(checked) if !checked.current => t(loc, "publication.derivation.stale"),
        Some(_) => t(loc, "graph.paper_note"),
        None => t(loc, "graph.paper_unchecked"),
    }];
    if inferred {
        notes.push(t(loc, "graph.paper_inferred"));
    }
    let open = use_context::<OpenDerivation>().zip(used.item());
    view! {
        <div class="graph-paper-use" data-testid="graph-paper-use" data-closed=used.closed().to_string()>
            <span>{title}</span>
            <span class="graph-level" data-level=used.level_name()
                data-closed=used.closed().to_string()>{used.level(loc)}</span>
            {used.checked.as_ref().map(|checked| view! { <span>{checked.missing(loc)}</span> })}
            {open.map(|(open, item)| view! {
                <button type="button" class="journey-link" data-testid="graph-open-derivation"
                    on:click=move |_| open.0.call(item.clone())>{t(loc, "graph.open_derivation")}</button>
            })}
            <small class="graph-note">{notes.join(" ")}</small>
        </div>
    }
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
    let of = |key: &str| {
        visible
            .iter()
            .copied()
            .filter(|link| direction(link.edge, link.outgoing) == key)
            .collect::<Vec<_>>()
    };
    let inferred_upstream = of("graph.up")
        .iter()
        .any(|link| origin(link.edge) == "graph.origin.inferred");
    let context = of("graph.context");
    view!{
        <div class="graph-focus" data-testid="graph-focus">
            <div class="graph-focus-bar">
                <button type="button" class="btn-ghost graph-back"
                    on:click=move |_| { nav.back(); }>{compose_icon("arrow-left")}{t(loc,"graph.back")}</button>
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
            </div>
            <header>
                <div><small>{node_kind(loc,node)}</small><h2>{node.title.clone()}</h2>
                    {matches!(node.kind.as_str(),"data_asset"|"script").then(||node.ref_id.clone().map(|path|view!{<small>{path}</small>}))}
                </div>
                {open.map(|(id,action,key)|view!{<button class="journey-link" on:click=move |_|action.call(id.clone())>{t(loc,key)}</button>})}
            </header>
            {missing_source(node,links).then(||view!{<p class="graph-note graph-warning" data-testid="graph-missing">{t(loc,"graph.missing")}</p>})}
            {inferred_only.then(||view!{<p class="graph-note">{t(loc,"graph.source_inferred")}</p>})}
            {(node.kind=="script").then(||view!{<p class="graph-note">{t(loc,scope_note)}</p>})}
            {paper_uses(links).iter().map(|used| paper_use(loc, used, inferred_upstream)).collect_view()}
            <div class="graph-neighborhood">
                {lane(loc, "graph.up", of("graph.up"), nav)}
                {lane(loc, "graph.down", of("graph.down"), nav)}
            </div>
            {(!context.is_empty()).then(|| view! {
                <div class="graph-context">{lane(loc, "graph.context", context, nav)}</div>
            })}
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

    fn with(edge: ResearchEdge, metadata: serde_json::Value) -> ResearchEdge {
        ResearchEdge {
            metadata_json: metadata.to_string(),
            ..edge
        }
    }

    #[test]
    fn the_index_follows_the_way_research_goes() {
        let at = |kind: &str| flow().iter().position(|known| *known == kind).unwrap();
        let order = [
            "data_asset",
            "script",
            "run",
            "artifact",
            "finding",
            "paper",
            "session",
        ];
        assert!(order.windows(2).all(|pair| at(pair[0]) < at(pair[1])));
        // Every kind the host knows has a place.
        assert_eq!(flow().len(), shared::KINDS.len());
    }

    #[test]
    fn a_file_of_the_paper_is_judged_by_the_papers_latest_version() {
        let paper = ResearchNode {
            ref_id: Some("pub".into()),
            ..node("publication:pub", "paper")
        };
        let used = |version: i64, level: &str, gaps: u64, current: bool| {
            with(
                link("publication:pub", "plot", "uses_evidence"),
                serde_json::json!({
                    "revision_number": version, "revision_id": format!("r{version}"),
                    "item_id": format!("item{version}"), "derivation_level": level,
                    "derivation_gaps": gaps, "derivation_of_this_file": current,
                }),
            )
        };
        let graph = ResearchGraph {
            nodes: vec![
                paper,
                node("other", "paper"),
                node("plot", "artifact"),
                node("table", "artifact"),
                node("draft", "artifact"),
                node("fit", "run"),
            ],
            // Listed in no order of versions: a new version keeps the dates
            // of the relations it repeats.
            edges: vec![
                used(2, "closed", 0, true),
                used(1, "none", 1, true),
                link("other", "plot", "uses_evidence"),
                link("other", "table", "candidate_evidence"),
                with(
                    link("publication:pub", "draft", "uses_evidence"),
                    serde_json::json!({
                        "derivation_level": "closed", "derivation_gaps": 0,
                        "derivation_of_this_file": false,
                    }),
                ),
                with(
                    link("publication:pub", "fit", "uses_evidence"),
                    serde_json::json!({ "source_kind": "run" }),
                ),
            ],
        };
        let idx = Index::new(&graph);
        let uses = paper_uses(idx.links("plot"));
        assert_eq!(uses.len(), 2);
        assert!(uses[0].closed());
        assert_eq!(uses[0].level(Locale::En), "Chain closed");
        assert_eq!(
            uses[0].item(),
            Some(PaperItem {
                publication_id: "pub".into(),
                revision_id: "r2".into(),
                item_id: "item2".into(),
            })
        );
        // A use nobody checked is not closed, and leads to no card.
        assert!(uses[1].open());
        assert_eq!(uses[1].level_name(), "unchecked");
        assert_eq!(uses[1].level(Locale::Zh), "推导未核查");
        assert_eq!(uses[1].item(), None);
        // A candidate is not a use, and a check of an earlier file closes nothing.
        assert!(paper_uses(idx.links("table")).is_empty());
        assert!(paper_uses(idx.links("draft"))[0].open());
        // A run the paper cites is used, and has no derivation to be open.
        assert!(!paper_uses(idx.links("fit"))[0].open());

        let count = |filter| {
            graph
                .nodes
                .iter()
                .filter(|node| passes(filter, node, idx.links(&node.id)))
                .count()
        };
        assert_eq!(count(Filter::All), 6);
        assert_eq!(count(Filter::Paper), 3);
        // The plot is closed for one paper and unchecked for the other.
        assert_eq!(count(Filter::Open), 2);
        // Nothing on record wrote any of the three results.
        assert_eq!(count(Filter::Unsourced), 3);
    }

    #[test]
    fn a_long_section_folds_its_files_by_folder() {
        let asset = |path: &str| ResearchNode {
            ref_id: Some(path.into()),
            ..node(path, "data_asset")
        };
        let mut nodes: Vec<_> = (0..UNFOLDED)
            .map(|i| asset(&format!("raw/s{i}.rds")))
            .collect();
        nodes.push(asset("path:meta/samples.csv"));
        nodes.push(asset("notes.txt"));
        nodes.push(node("made", "artifact"));
        nodes.push(node("script:scripts/plot.R", "script"));
        let graph = ResearchGraph {
            nodes,
            edges: vec![with(
                link("script:scripts/plot.R", "made", "script_writes"),
                serde_json::json!({ "path": "results/fig/a.png" }),
            )],
        };
        let idx = Index::new(&graph);
        let assets: Vec<_> = graph
            .nodes
            .iter()
            .filter(|node| node.kind == "data_asset")
            .collect();
        let (plain, folds) = fold(Locale::En, &idx, assets.clone());
        // A folder with one file and a file in no folder stay as they are.
        assert_eq!(
            plain.iter().map(|node| &node.id).collect::<Vec<_>>(),
            ["path:meta/samples.csv", "notes.txt"]
        );
        assert_eq!(folds.len(), 1);
        assert_eq!(folds[0].title, "raw/");
        assert_eq!(folds[0].nodes.len(), UNFOLDED);
        // A section that fits is listed outright.
        let (plain, folds) = fold(Locale::En, &idx, assets[..UNFOLDED].to_vec());
        assert_eq!((plain.len(), folds.len()), (UNFOLDED, 0));
        // A result has its path on the relation that wrote it.
        assert_eq!(
            path_of(&graph.nodes[UNFOLDED + 2], idx.links("made")).as_deref(),
            Some("results/fig/a.png")
        );
        assert_eq!(folder("results/fig/a.png"), Some("results/fig"));
        assert_eq!(folder("a.png"), None);
    }
}
