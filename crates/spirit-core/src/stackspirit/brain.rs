//! The Shared Brain read model: `stackspirit --json brain --scope <scope> status|snapshot|recall|reflect|install`.
//!
//! The views are path-free (the sidecar `root` StackSpirit prints is dropped at parse time) and
//! carry only redacted brain text; the desktop never sees a secret value. Parsing is lenient about
//! missing optional fields so a server one minor version behind still fills the Brain tab.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::SpiritError;
use crate::wire::ProjectName;

/// The Global Orchestrator scope name.
pub const BRAIN_GLOBAL_SCOPE: &str = "global";

/// Longest recall query the desktop forwards.
pub const BRAIN_QUERY_MAX_CHARS: usize = 500;

/// Hindsight sidecar state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainSidecarView {
    /// True when `hindsight-embed` runs.
    pub installed: bool,
    /// Reported version, when installed.
    pub version: Option<String>,
}

/// `brain status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainStatusView {
    /// `global` or a project name.
    pub scope: String,
    /// `hindsight` (Active) or `fail_open_local` (hot-tier fallback).
    pub mode: String,
    /// Sidecar state.
    pub hindsight: BrainSidecarView,
    /// Memory bank name.
    pub bank: String,
    /// `MEMORY.md` size.
    pub memory_bytes: u64,
    /// `DECISIONS.md` size.
    pub decisions_bytes: u64,
    /// Retained entries in the local log.
    pub retained_entries: u64,
    /// Entries not yet synced to Hindsight.
    pub unsynced_entries: u64,
}

/// `brain snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainSnapshotView {
    /// Scope.
    pub scope: String,
    /// True when a reflect produced a mental model.
    pub mental_model_cached: bool,
    /// Standing mental model.
    pub mental_model: Option<String>,
    /// `MEMORY.md` text.
    pub memory: String,
    /// `DECISIONS.md` text.
    pub decisions: String,
}

/// One recall hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrainRecallHit {
    /// `hindsight` or `local`.
    pub source: String,
    /// `note`, `decision`, `fact`, ...
    pub kind: String,
    /// Hit text.
    pub text: String,
    /// Relevance, when the source ranks.
    pub score: Option<f64>,
}

/// `brain recall <query>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrainRecallView {
    /// Scope.
    pub scope: String,
    /// Query that ran.
    pub query: String,
    /// True when Hindsight served the query.
    pub hindsight: bool,
    /// Hits, best first.
    pub hits: Vec<BrainRecallHit>,
    /// Standing mental model, when present.
    pub mental_model: Option<String>,
}

/// `brain reflect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainReflectView {
    /// Scope.
    pub scope: String,
    /// `hindsight` or `local`.
    pub via: String,
    /// Why Hindsight was not used.
    pub fallback_reason: Option<String>,
    /// Size of the refreshed mental model.
    pub mental_model_bytes: u64,
}

/// One node of the Brain graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainGraphNode {
    /// Stable id.
    pub id: String,
    /// Display label.
    pub label: String,
    /// `entity`, `decision`, `fact`, `job`, `session` or `topic`.
    pub kind: String,
    /// Redacted summary text.
    pub summary: String,
    /// ISO-8601 time, when known.
    pub timestamp: Option<String>,
    /// Mentions / occurrences.
    pub weight: u32,
    /// True when part of the query's subgraph.
    pub highlighted: bool,
}

/// One edge of the Brain graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainGraphEdge {
    /// Stable id.
    pub id: String,
    /// Source node id.
    pub source: String,
    /// Target node id.
    pub target: String,
    /// `mentions`, `decided_for`, `related_to`, `from_session` or `supersedes`.
    pub relation: String,
    /// Occurrences.
    pub weight: u32,
    /// True when part of the query's subgraph.
    pub highlighted: bool,
}

/// `brain graph [--query <text>]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainGraphView {
    /// Scope.
    pub scope: String,
    /// `hindsight` or `local`.
    pub source: String,
    /// Nodes.
    pub nodes: Vec<BrainGraphNode>,
    /// Edges.
    pub edges: Vec<BrainGraphEdge>,
}

/// The saved Brain / Hindsight model choice (`brain model show|set|local-only`).
///
/// Path-free and key-free: only the `provider/model` id and the sync layer name are kept.
/// `Configured` never means live routing; the owner verifies that separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainModelView {
    /// `hindsight` (a model is configured), `local_only` (opted out) or `unset` (no choice yet).
    pub mode: String,
    /// `provider/model`, when `mode` is `hindsight`.
    pub model: Option<String>,
    /// `direct` or `warm_session`, after a `set`; `None` on `show`.
    pub layer: Option<String>,
}

/// Longest `provider/model` id the desktop forwards.
pub const BRAIN_MODEL_MAX_CHARS: usize = 200;

/// Local-only sentinel accepted by `brain_model_set`.
pub const BRAIN_MODEL_LOCAL_ONLY: &str = "local-only";

/// Validates a `provider/model` id or the `local-only` sentinel; returns the trimmed text.
pub fn validate_brain_model(model: &str) -> Result<String, SpiritError> {
    let model = model.trim();
    if model == BRAIN_MODEL_LOCAL_ONLY {
        return Ok(model.to_owned());
    }
    let ok_len = !model.is_empty() && model.chars().count() <= BRAIN_MODEL_MAX_CHARS;
    let ok_chars = model
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | ':' | '@' | '+'));
    let (provider, name) = model.split_once('/').unwrap_or(("", ""));
    if !ok_len || !ok_chars || provider.is_empty() || name.is_empty() || model.starts_with('-') {
        return Err(SpiritError::invalid_input(
            "brain model",
            "must be `provider/model` or `local-only`",
        ));
    }
    Ok(model.to_owned())
}

/// Validates a scope: `global` or a project slug.
pub fn validate_brain_scope(scope: &str) -> Result<(), SpiritError> {
    if scope == BRAIN_GLOBAL_SCOPE {
        return Ok(());
    }
    ProjectName::parse(scope).map(|_| ()).map_err(|_| {
        SpiritError::invalid_input("brain scope", "must be `global` or a project name")
    })
}

/// Validates and trims a recall query.
pub fn validate_brain_query(query: &str) -> Result<String, SpiritError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(SpiritError::invalid_input(
            "recall query",
            "must not be empty",
        ));
    }
    if query.chars().count() > BRAIN_QUERY_MAX_CHARS {
        return Err(SpiritError::invalid_input("recall query", "is too long"));
    }
    Ok(query.to_owned())
}

fn document(name: &str, bytes: &[u8]) -> Result<Value, SpiritError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|err| SpiritError::parse(name, err))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err(SpiritError::parse(name, "expected a JSON object"))
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn opt_text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .filter(|text| !text.trim().is_empty())
}

fn number(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn sidecar(value: Option<&Value>) -> BrainSidecarView {
    let state = value.and_then(|v| v.get("state")).and_then(Value::as_str);
    BrainSidecarView {
        installed: state == Some("installed"),
        version: value.and_then(|v| opt_text(v, "version")),
    }
}

/// Parses `brain status`.
pub fn parse_brain_status(bytes: &[u8]) -> Result<BrainStatusView, SpiritError> {
    let value = document("brain status", bytes)?;
    let hindsight = sidecar(value.get("hindsight"));
    let mode = match opt_text(&value, "mode") {
        Some(mode) => mode,
        None if hindsight.installed => "hindsight".to_owned(),
        None => "fail_open_local".to_owned(),
    };
    let hot = value.get("hot_tier").cloned().unwrap_or(Value::Null);
    Ok(BrainStatusView {
        scope: text(&value, "scope"),
        mode,
        hindsight,
        bank: text(&value, "bank"),
        memory_bytes: number(&hot, "memory_bytes"),
        decisions_bytes: number(&hot, "decisions_bytes"),
        retained_entries: number(&value, "retained_entries"),
        unsynced_entries: number(&value, "unsynced_entries"),
    })
}

/// Parses `brain snapshot`.
pub fn parse_brain_snapshot(bytes: &[u8]) -> Result<BrainSnapshotView, SpiritError> {
    let value = document("brain snapshot", bytes)?;
    let mental_model = opt_text(&value, "mental_model");
    Ok(BrainSnapshotView {
        scope: text(&value, "scope"),
        mental_model_cached: value
            .get("mental_model_cached")
            .and_then(Value::as_bool)
            .unwrap_or(mental_model.is_some()),
        mental_model,
        memory: text(&value, "memory"),
        decisions: text(&value, "decisions"),
    })
}

/// Parses `brain recall`.
pub fn parse_brain_recall(bytes: &[u8]) -> Result<BrainRecallView, SpiritError> {
    let value = document("brain recall", bytes)?;
    let hits = value
        .get("hits")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| BrainRecallHit {
                    source: text(row, "source"),
                    kind: text(row, "kind"),
                    text: text(row, "text"),
                    score: row.get("score").and_then(Value::as_f64),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(BrainRecallView {
        scope: text(&value, "scope"),
        query: text(&value, "query"),
        hindsight: value
            .get("hindsight")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        hits,
        mental_model: opt_text(&value, "mental_model"),
    })
}

/// Parses `brain reflect`.
pub fn parse_brain_reflect(bytes: &[u8]) -> Result<BrainReflectView, SpiritError> {
    let value = document("brain reflect", bytes)?;
    Ok(BrainReflectView {
        scope: text(&value, "scope"),
        via: text(&value, "via"),
        fallback_reason: opt_text(&value, "fallback_reason"),
        mental_model_bytes: number(&value, "mental_model_bytes"),
    })
}

/// Parses `brain graph`.
pub fn parse_brain_graph(bytes: &[u8]) -> Result<BrainGraphView, SpiritError> {
    let value = document("brain graph", bytes)?;
    let rows = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let weight = |row: &Value| number(row, "weight").clamp(1, u64::from(u32::MAX)) as u32;
    let flag = |row: &Value| {
        row.get("highlighted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    Ok(BrainGraphView {
        scope: text(&value, "scope"),
        source: opt_text(&value, "source").unwrap_or_else(|| "local".to_owned()),
        nodes: rows("nodes")
            .iter()
            .map(|row| BrainGraphNode {
                id: text(row, "id"),
                label: text(row, "label"),
                kind: text(row, "kind"),
                summary: text(row, "summary"),
                timestamp: opt_text(row, "timestamp"),
                weight: weight(row),
                highlighted: flag(row),
            })
            .collect(),
        edges: rows("edges")
            .iter()
            .map(|row| BrainGraphEdge {
                id: text(row, "id"),
                source: text(row, "source"),
                target: text(row, "target"),
                relation: text(row, "relation"),
                weight: weight(row),
                highlighted: flag(row),
            })
            .collect(),
    })
}

/// Parses `brain install` (the new sidecar state).
pub fn parse_brain_install(bytes: &[u8]) -> Result<BrainSidecarView, SpiritError> {
    let value = document("brain install", bytes)?;
    Ok(sidecar(Some(&value)))
}

/// Parses `brain model show` (`null`, `{"mode":"hindsight","model":..}` or `{"mode":"local_only"}`).
pub fn parse_brain_model(bytes: &[u8]) -> Result<BrainModelView, SpiritError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|err| SpiritError::parse("brain model", err))?;
    if value.is_null() {
        return Ok(BrainModelView {
            mode: "unset".to_owned(),
            model: None,
            layer: None,
        });
    }
    if !value.is_object() {
        return Err(SpiritError::parse("brain model", "expected a JSON object"));
    }
    match opt_text(&value, "mode").as_deref() {
        Some("local_only") => Ok(BrainModelView {
            mode: "local_only".to_owned(),
            model: None,
            layer: None,
        }),
        Some("hindsight") => Ok(BrainModelView {
            mode: "hindsight".to_owned(),
            model: opt_text(&value, "model"),
            layer: None,
        }),
        _ => Err(SpiritError::parse("brain model", "unknown mode")),
    }
}

/// Parses `brain model set` (a sync outcome `{"model","layer",...}`) or the local-only reply.
/// File paths, shim URLs and key env names in the outcome are dropped.
pub fn parse_brain_model_set(bytes: &[u8]) -> Result<BrainModelView, SpiritError> {
    let value = document("brain model set", bytes)?;
    if opt_text(&value, "mode").as_deref() == Some("local_only") {
        return parse_brain_model(bytes);
    }
    let model = opt_text(&value, "model")
        .ok_or_else(|| SpiritError::parse("brain model set", "missing model"))?;
    Ok(BrainModelView {
        mode: "hindsight".to_owned(),
        model: Some(model),
        layer: opt_text(&value, "layer"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_show_parses_all_three_states() {
        assert_eq!(parse_brain_model(b"null").unwrap().mode, "unset");
        let view =
            parse_brain_model(br#"{"mode":"hindsight","model":"deepseek/deepseek-chat"}"#).unwrap();
        assert_eq!(view.model.as_deref(), Some("deepseek/deepseek-chat"));
        assert_eq!(
            parse_brain_model(br#"{"mode":"local_only"}"#).unwrap().mode,
            "local_only"
        );
        assert!(parse_brain_model(b"[]").is_err());
        assert!(parse_brain_model(br#"{"mode":"x"}"#).is_err());
    }

    #[test]
    fn model_set_drops_paths_and_key_names() {
        let view = parse_brain_model_set(
            br#"{"model":"deepseek/deepseek-chat","layer":"direct","provider":"deepseek",
                "key_env":"DEEPSEEK_API_KEY","files":["/home/u/.hindsight/profile.conf"]}"#,
        )
        .unwrap();
        assert_eq!(view.layer.as_deref(), Some("direct"));
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("/home/u") && !json.contains("DEEPSEEK_API_KEY"));
        assert_eq!(
            parse_brain_model_set(br#"{"mode":"local_only"}"#)
                .unwrap()
                .mode,
            "local_only"
        );
        assert!(parse_brain_model_set(br#"{"layer":"direct"}"#).is_err());
    }

    #[test]
    fn model_validation() {
        assert_eq!(
            validate_brain_model(" opencode/big-pickle ").unwrap(),
            "opencode/big-pickle"
        );
        assert_eq!(validate_brain_model("local-only").unwrap(), "local-only");
        assert!(validate_brain_model("openrouter/a/b:free").is_ok());
        for bad in ["", "nomodel", "/x", "x/", "--flag/x", "a b/c", "a/b;rm"] {
            assert!(validate_brain_model(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn status_parses_and_drops_the_root_path() {
        let json = br#"{"scope":"global","root":"/home/u/.stackspirit/brains/global",
            "hindsight":{"state":"installed","version":"0.4.1"},"mode":"hindsight",
            "bank":"stackspirit-global","hot_tier":{"memory_bytes":120,"decisions_bytes":40},
            "retained_entries":7,"unsynced_entries":2}"#;
        let view = parse_brain_status(json).unwrap();
        assert!(view.hindsight.installed);
        assert_eq!(view.hindsight.version.as_deref(), Some("0.4.1"));
        assert_eq!(view.mode, "hindsight");
        assert_eq!((view.memory_bytes, view.decisions_bytes), (120, 40));
        assert_eq!((view.retained_entries, view.unsynced_entries), (7, 2));
        assert!(!serde_json::to_string(&view).unwrap().contains("/home/u"));
    }

    #[test]
    fn status_falls_back_when_not_installed() {
        let view = parse_brain_status(br#"{"scope":"demo","hindsight":{"state":"not_installed"}}"#)
            .unwrap();
        assert!(!view.hindsight.installed);
        assert_eq!(view.mode, "fail_open_local");
        assert_eq!(view.retained_entries, 0);
    }

    #[test]
    fn snapshot_parses_optional_mental_model() {
        let view = parse_brain_snapshot(
            br##"{"scope":"global","mental_model_cached":false,"mental_model":null,
                "memory":"# Memory\n- a","decisions":"# Decisions"}"##,
        )
        .unwrap();
        assert!(!view.mental_model_cached);
        assert!(view.mental_model.is_none());
        assert!(view.memory.contains("- a"));
    }

    #[test]
    fn recall_parses_hits_with_and_without_score() {
        let view = parse_brain_recall(
            br#"{"scope":"global","query":"db","hindsight":false,"hits":[
              {"source":"local","kind":"decision","text":"use sqlite","score":0.5},
              {"source":"local","kind":"note","text":"x"}],"mental_model":null}"#,
        )
        .unwrap();
        assert_eq!(view.hits.len(), 2);
        assert_eq!(view.hits[0].score, Some(0.5));
        assert_eq!(view.hits[1].score, None);
    }

    #[test]
    fn reflect_and_install_parse() {
        let view = parse_brain_reflect(
            br#"{"scope":"global","via":"local","fallback_reason":"hindsight is not installed","mental_model_bytes":88}"#,
        )
        .unwrap();
        assert_eq!(view.via, "local");
        assert_eq!(view.mental_model_bytes, 88);
        assert!(
            parse_brain_install(br#"{"state":"installed","version":"1"}"#)
                .unwrap()
                .installed
        );
    }

    #[test]
    fn graph_parses_nodes_and_edges() {
        let view = parse_brain_graph(
            br#"{"scope":"global","source":"local","nodes":[
              {"id":"job:ss-1","label":"ss-1","kind":"job","summary":"Job ss-1","timestamp":null,"weight":2,"highlighted":true}],
              "edges":[{"id":"a>mentions>b","source":"a","target":"b","relation":"mentions","weight":1,"highlighted":false}]}"#,
        )
        .unwrap();
        assert_eq!(view.nodes.len(), 1);
        assert!(view.nodes[0].highlighted);
        assert_eq!(view.edges[0].relation, "mentions");
        assert!(parse_brain_graph(b"[]").is_err());
    }

    #[test]
    fn non_objects_are_parse_errors() {
        assert!(parse_brain_status(b"[]").is_err());
        assert!(parse_brain_recall(b"nope").is_err());
    }

    #[test]
    fn scope_and_query_validation() {
        assert!(validate_brain_scope("global").is_ok());
        assert!(validate_brain_scope("demo-app").is_ok());
        assert!(validate_brain_scope("../x").is_err());
        assert!(validate_brain_scope("").is_err());
        assert!(validate_brain_query("  ").is_err());
        assert_eq!(validate_brain_query(" db ").unwrap(), "db");
    }
}
