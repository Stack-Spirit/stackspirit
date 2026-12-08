//! The Brain graph: a deterministic nodes/edges projection of everything the brain stores.
//!
//! The local builder reads `MEMORY.md`, `DECISIONS.md`, `MENTAL_MODEL.md` and every retained
//! JSONL entry, extracts entities (systems, crates, paths), job ids and sessions, and links them
//! with `mentions` / `decided_for` / `from_session` / `related_to` / `supersedes` edges. When
//! Hindsight is ready its recalled memories are projected through the same extractor and merged.
//! An optional query highlights the matching nodes and their 1-hop neighbours.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use super::hot::{clip_bytes, read_hot};
use super::local;
use super::service::Brain;
use super::sidecar::Sidecar;
use crate::error::CoreError;

/// Newest retained entries projected into one graph.
const MAX_ENTRIES: usize = 500;

/// Systems and projects always recognised as entity nodes.
const KNOWN_ENTITIES: &[&str] = &[
    "Global Orchestrator",
    "StackSpirit",
    "Hindsight",
    "Headroom",
    "OpenCode",
    "Desktop",
    "VPS",
    "Tauri",
    "MCP",
    "SSH",
];

/// What a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// A system, project, crate or path.
    Entity,
    /// A locked decision.
    Decision,
    /// A fact, note or memory.
    Fact,
    /// A job id such as `ss-315`.
    Job,
    /// A session.
    Session,
    /// A mental-model heading.
    Topic,
}

/// How two nodes relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// A memory mentions an entity or job.
    Mentions,
    /// A decision applies to an entity or job.
    DecidedFor,
    /// Co-occurrence or topic membership.
    RelatedTo,
    /// A memory came from a session.
    FromSession,
    /// A newer decision replaces an older one.
    Supersedes,
}

impl Relation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Mentions => "mentions",
            Self::DecidedFor => "decided_for",
            Self::RelatedTo => "related_to",
            Self::FromSession => "from_session",
            Self::Supersedes => "supersedes",
        }
    }
}

/// One graph node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphNode {
    /// Stable id.
    pub id: String,
    /// Short display label.
    pub label: String,
    /// Node kind.
    pub kind: NodeKind,
    /// Redacted, clipped text.
    pub summary: String,
    /// ISO-8601 time, when known.
    pub timestamp: Option<String>,
    /// Mentions / occurrences.
    pub weight: u32,
    /// True when the node is part of the query's subgraph.
    pub highlighted: bool,
}

/// One graph edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphEdge {
    /// Stable id.
    pub id: String,
    /// Source node id.
    pub source: String,
    /// Target node id.
    pub target: String,
    /// Relation.
    pub relation: Relation,
    /// Occurrences.
    pub weight: u32,
    /// True when the edge is part of the query's subgraph.
    pub highlighted: bool,
}

/// The `brain graph` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrainGraph {
    /// Scope.
    pub scope: String,
    /// `hindsight` when Hindsight memories were merged, else `local`.
    pub source: String,
    /// Nodes, sorted by id.
    pub nodes: Vec<GraphNode>,
    /// Edges, sorted by id.
    pub edges: Vec<GraphEdge>,
}

struct Item {
    kind: NodeKind,
    id: String,
    text: String,
    ts: Option<String>,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

fn job_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b[a-z]{2,6}-\d{1,5}\b")
}

fn session_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b(?:[Ss]ession\s+|ses_)([A-Za-z0-9][A-Za-z0-9_\-]{5,})")
}

fn path_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b[\w.\-]+(?:/[\w.\-]+)+")
}

fn crate_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\b(?:stackspirit|spirit)-[a-z][a-z\-]*\b")
}

fn hash(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1)
        .map(str::to_lowercase)
        .collect()
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let (h, n) = (haystack.to_lowercase(), needle.to_lowercase());
    let mut from = 0;
    while let Some(pos) = h[from..].find(&n) {
        let start = from + pos;
        let end = start + n.len();
        let before = h[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = h[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = end;
    }
    false
}

#[derive(Default)]
struct Builder {
    nodes: BTreeMap<String, GraphNode>,
    edges: BTreeMap<String, GraphEdge>,
}

impl Builder {
    fn node(&mut self, id: String, label: &str, kind: NodeKind, summary: &str, ts: Option<String>) {
        let entry = self.nodes.entry(id.clone()).or_insert_with(|| GraphNode {
            id,
            label: clip_bytes(label, 80),
            kind,
            summary: clip_bytes(summary, 240),
            timestamp: ts.clone(),
            weight: 0,
            highlighted: false,
        });
        entry.weight += 1;
        if ts.is_some() && (entry.timestamp.is_none() || ts < entry.timestamp) && kind == NodeKind::Entity {
            entry.timestamp = ts;
        }
    }

    fn edge(&mut self, source: &str, target: &str, relation: Relation) {
        if source == target {
            return;
        }
        let id = format!("{source}>{}>{target}", relation.as_str());
        self.edges
            .entry(id.clone())
            .and_modify(|e| e.weight += 1)
            .or_insert(GraphEdge {
                id,
                source: source.to_owned(),
                target: target.to_owned(),
                relation,
                weight: 1,
                highlighted: false,
            });
    }

    /// Adds `item` plus the entities it references; returns the entity node ids.
    fn add_item(&mut self, item: &Item) -> Vec<String> {
        let first = normalize(item.text.lines().next().unwrap_or(""));
        self.node(
            item.id.clone(),
            &first,
            item.kind,
            &normalize(&item.text),
            item.ts.clone(),
        );
        let relation = if item.kind == NodeKind::Decision {
            Relation::DecidedFor
        } else {
            Relation::Mentions
        };
        let mut referenced: Vec<String> = Vec::new();
        for m in job_re().find_iter(&item.text) {
            let id = format!("job:{}", m.as_str());
            self.node(
                id.clone(),
                m.as_str(),
                NodeKind::Job,
                &format!("Job {}", m.as_str()),
                item.ts.clone(),
            );
            self.edge(&item.id, &id, relation);
            referenced.push(id);
        }
        for caps in session_re().captures_iter(&item.text) {
            let name = &caps[1];
            let id = format!("session:{name}");
            self.node(
                id.clone(),
                name,
                NodeKind::Session,
                &format!("Session {name}"),
                item.ts.clone(),
            );
            self.edge(&item.id, &id, Relation::FromSession);
        }
        let mut entities: BTreeSet<String> = BTreeSet::new();
        for known in KNOWN_ENTITIES {
            if contains_word(&item.text, known) {
                entities.insert((*known).to_owned());
            }
        }
        for m in crate_re().find_iter(&item.text).chain(path_re().find_iter(&item.text)) {
            let text = m.as_str().trim_matches(|c| c == '.' || c == '-');
            if text.len() > 2 && !job_re().is_match(text) {
                entities.insert(text.to_owned());
            }
        }
        for name in entities {
            let id = format!("entity:{}", name.to_lowercase());
            self.node(id.clone(), &name, NodeKind::Entity, &name, item.ts.clone());
            self.edge(&item.id, &id, relation);
            referenced.push(id);
        }
        referenced
    }
}

fn local_items(brain: &Brain<'_>) -> Result<Vec<Item>, CoreError> {
    let deps = brain.deps();
    let scope = brain.scope();
    let mut items = Vec::new();
    let entries = local::read_all(deps, scope)?;
    let skip = entries.len().saturating_sub(MAX_ENTRIES);
    let mut entry_firsts = BTreeSet::new();
    for entry in entries.into_iter().skip(skip) {
        let kind = match entry.kind.as_str() {
            "decision" => NodeKind::Decision,
            _ => NodeKind::Fact,
        };
        entry_firsts.insert(normalize(entry.text.lines().next().unwrap_or("")));
        items.push(Item {
            kind,
            id: format!(
                "{}:{}",
                if kind == NodeKind::Decision { "decision" } else { "fact" },
                entry.id
            ),
            text: brain.clean_text(&entry.text),
            ts: Some(entry.at),
        });
    }
    let hot = read_hot(deps, scope)?;
    for (kind, body) in [(NodeKind::Fact, hot.memory), (NodeKind::Decision, hot.decisions)] {
        for line in body.lines().filter_map(|l| l.trim().strip_prefix("- ")) {
            let text = normalize(line);
            if text.is_empty() || entry_firsts.contains(&text) {
                continue;
            }
            let prefix = if kind == NodeKind::Decision { "decision" } else { "fact" };
            items.push(Item {
                kind,
                id: format!("{prefix}:hot:{}", hash(&text)),
                text: brain.clean_text(&text),
                ts: None,
            });
        }
    }
    Ok(items)
}

fn add_mental_model(builder: &mut Builder, brain: &Brain<'_>) {
    let Some(model) = brain.mental_model() else { return };
    let mut topic: Option<String> = None;
    for line in model.lines().map(str::trim) {
        if let Some(title) = line.strip_prefix('#') {
            let title = title.trim_start_matches('#').trim();
            if title.is_empty() {
                continue;
            }
            let id = format!("topic:{}", hash(&title.to_lowercase()));
            builder.node(id.clone(), title, NodeKind::Topic, title, None);
            topic = Some(id);
        } else if let Some(text) = line.strip_prefix("- ") {
            let text = brain.clean_text(&normalize(text));
            if text.is_empty() {
                continue;
            }
            let item = Item {
                kind: NodeKind::Fact,
                id: format!("fact:model:{}", hash(&text)),
                text,
                ts: None,
            };
            builder.add_item(&item);
            if let Some(topic) = &topic {
                builder.edge(topic, &item.id, Relation::RelatedTo);
            }
        }
    }
}

fn link_cooccurrence(builder: &mut Builder, referenced: &[Vec<String>]) {
    for ids in referenced {
        let unique: BTreeSet<&String> = ids.iter().collect();
        let unique: Vec<&String> = unique.into_iter().collect();
        for (i, a) in unique.iter().enumerate() {
            for b in &unique[i + 1..] {
                builder.edge(a, b, Relation::RelatedTo);
            }
        }
    }
}

/// Newer decisions that share their entities and most of their wording with an older one
/// supersede it.
type DecisionRow = (String, Vec<String>, BTreeSet<String>, Option<String>);

fn link_supersedes(builder: &mut Builder, decisions: &[DecisionRow]) {
    for (i, (newer, ents, words, ts)) in decisions.iter().enumerate() {
        if ts.is_none() {
            continue;
        }
        for (older, older_ents, older_words, older_ts) in &decisions[..i] {
            if older_ts.is_none() || older_ts > ts {
                continue;
            }
            let shared = ents.iter().filter(|e| older_ents.contains(e)).count();
            let union = words.union(older_words).count().max(1);
            let jaccard = words.intersection(older_words).count() as f64 / union as f64;
            if shared >= 1 && jaccard >= 0.6 {
                builder.edge(newer, older, Relation::Supersedes);
            }
        }
    }
}

fn highlight(graph: &mut BrainGraph, query: &str) {
    let terms = tokens(query);
    if terms.is_empty() {
        return;
    }
    let matched: BTreeSet<String> = graph
        .nodes
        .iter()
        .filter(|n| {
            let hay = tokens(&format!("{} {}", n.label, n.summary));
            terms.iter().any(|t| hay.contains(t))
        })
        .map(|n| n.id.clone())
        .collect();
    let mut lit = matched.clone();
    for edge in &mut graph.edges {
        if matched.contains(&edge.source) || matched.contains(&edge.target) {
            lit.insert(edge.source.clone());
            lit.insert(edge.target.clone());
            edge.highlighted = true;
        }
    }
    for node in &mut graph.nodes {
        node.highlighted = lit.contains(&node.id);
    }
}

impl Brain<'_> {
    /// `brain graph`: the local graph, merged with Hindsight memories when Hindsight is ready;
    /// `query` highlights the matching nodes and their 1-hop neighbours.
    pub fn graph(&self, query: Option<&str>) -> Result<BrainGraph, CoreError> {
        let query = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| self.clean_text(q));
        let mut items = local_items(self)?;
        let mut source = "local";
        let sidecar = Sidecar::new(self.deps());
        if sidecar.ready().is_ok() {
            let ask = query.as_deref().unwrap_or("recent memories, decisions and entities");
            if let Ok(lines) = sidecar.recall(self.scope(), ask, 50) {
                for line in lines {
                    let text = self.clean_text(&normalize(&super::sidecar::strip_ansi(&line)));
                    if text.is_empty() {
                        continue;
                    }
                    source = "hindsight";
                    items.push(Item {
                        kind: NodeKind::Fact,
                        id: format!("fact:hindsight:{}", hash(&text)),
                        text,
                        ts: None,
                    });
                }
            }
        }
        let mut builder = Builder::default();
        let mut referenced = Vec::new();
        let mut decisions = Vec::new();
        for item in &items {
            if builder.nodes.contains_key(&item.id) {
                continue;
            }
            let ids = builder.add_item(item);
            if item.kind == NodeKind::Decision {
                decisions.push((item.id.clone(), ids.clone(), tokens(&item.text), item.ts.clone()));
            }
            referenced.push(ids);
        }
        add_mental_model(&mut builder, self);
        link_cooccurrence(&mut builder, &referenced);
        link_supersedes(&mut builder, &decisions);
        let mut graph = BrainGraph {
            scope: self.scope().to_string(),
            source: source.to_owned(),
            nodes: builder.nodes.into_values().collect(),
            edges: builder.edges.into_values().collect(),
        };
        if let Some(query) = query {
            highlight(&mut graph, &query);
        }
        Ok(graph)
    }
}
