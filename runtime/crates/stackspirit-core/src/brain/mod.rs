//! The Global Orchestrator Shared Brain (Phase 3).
//!
//! Every orchestrator scope (`global` and each project) owns a brain root under
//! `<home>/brains/<scope>/`:
//!
//! * a **hot tier** of two short Markdown files, `MEMORY.md` (stable truth) and `DECISIONS.md`
//!   (locked choices), small enough to ride in `session_context` and stay prompt-cache friendly;
//! * a managed **Hindsight** sidecar (`hindsight-embed`, embedded `pg0`, no Docker) for deep
//!   temporal/graph memory and standing mental models;
//! * a local `retained.jsonl` log with a lexical index that keeps `recall` working when the
//!   sidecar is not installed (**fail-open**), plus a cached `MENTAL_MODEL.md`.
//!
//! Lifecycle capture is automatic: [`hooks`] retains the turns a `PreCompact` is about to fold
//! and the `report.md` of every completed job. Everything that enters the brain or leaves it
//! passes the vault redactor and the token-shape scrubber; the AI never sees a secret value.

pub mod doctor;
pub mod extract;
pub mod graph;
pub mod hooks;
pub mod hot;
pub mod local;
pub mod model;
pub mod service;
pub mod shim;
pub mod sidecar;

use std::path::PathBuf;

use stackspirit_store::NodePaths;

use crate::error::CoreError;

pub use doctor::{DoctorCheck, DoctorReport};
pub use graph::{BrainGraph, GraphEdge, GraphNode, NodeKind, Relation};
pub use hooks::{
    BrainPreCompact, handoff_extract, job_completed, pre_compact_hook, scope_of_project, session_brain_value,
};
pub use hot::{HotFile, HotTier, HotUpdate};
pub use model::{BrainModelChoice, ModelRef, SyncOutcome};
pub use service::{Brain, BrainSnapshot, RecallHit, RecallResult, RetainKind, RetainOutcome};
pub use sidecar::{HindsightState, Sidecar};

/// The scope name of the Global Orchestrator brain.
pub const GLOBAL_SCOPE: &str = "global";

/// A validated brain scope: `global` or a project name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrainScope(String);

impl BrainScope {
    /// The Global Orchestrator scope.
    pub fn global() -> Self {
        Self(GLOBAL_SCOPE.to_owned())
    }

    /// Parses a scope name (`global` or a project name); path separators and dots-first are refused.
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        let text = text.trim();
        let valid = !text.is_empty()
            && text.len() <= 64
            && !text.starts_with('.')
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(CoreError::Invalid(format!(
                "invalid brain scope `{text}`: use `global` or a project name"
            )))
        }
    }

    /// Returns the scope name.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true for the Global Orchestrator scope.
    pub fn is_global(&self) -> bool {
        self.0 == GLOBAL_SCOPE
    }

    /// The Hindsight memory bank that backs this scope.
    pub fn bank(&self) -> String {
        format!("stackspirit-{}", self.0)
    }
}

impl std::fmt::Display for BrainScope {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// `<home>/brains`.
pub fn brains_root(paths: &NodePaths) -> PathBuf {
    paths.root().join("brains")
}

/// `<home>/brains/<scope>`.
pub fn scope_dir(paths: &NodePaths, scope: &BrainScope) -> PathBuf {
    brains_root(paths).join(scope.as_str())
}

pub(crate) fn io_error(path: &std::path::Path, source: std::io::Error) -> CoreError {
    CoreError::Io {
        path: path.display().to_string(),
        source,
    }
}
