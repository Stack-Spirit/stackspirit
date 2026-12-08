//! Why a queued job is not running yet.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The concrete reason the dispatcher is holding a queued job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum QueueWaitKind {
    /// No idle worker (or verifier) slot.
    Slots,
    /// A running job holds overlapping `owns` globs.
    Owns,
    /// Upstream `needs` are not done yet.
    Deps,
    /// The executor provider has no free concurrent session.
    Provider,
    /// The job's profile is not configured.
    Profile,
    /// Every usable provider is in a limit cooldown.
    Limit,
    /// Capacity admission (RAM/CPU) is holding the job.
    Capacity,
}

/// A typed wait reason for one queued job. Safe to show: it names jobs and providers, never paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueueWait {
    /// What kind of hold this is.
    pub kind: QueueWaitKind,
    /// Jobs or providers involved (blockers, unmet dependencies, limited provider).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// Optional safe text, such as the overlapping glob patterns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl QueueWait {
    /// A reason with no counterpart or detail.
    pub fn bare(kind: QueueWaitKind) -> Self {
        Self {
            kind,
            with: Vec::new(),
            detail: None,
        }
    }
}
