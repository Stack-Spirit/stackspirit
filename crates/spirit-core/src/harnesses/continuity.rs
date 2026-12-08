//! Harness continuity tiers: how far StackSpirit can continue a session in a harness.
//!
//! The **display** of history is universal: it always comes from the home
//! `session_events`, never from the harness. A tier only describes how far the harness
//! can *continue* the conversation. The manifest is authoritative; the UI sentence comes
//! from [`ContinuityAffordance::for_tiers`] so it can never imply native continuity that
//! the manifest does not declare. See `docs/HARNESS-CONTINUITY.md`.

use serde::{Deserialize, Serialize};

use crate::error::SpiritError;

/// One continuity capability. The declaration order is the canonical order a manifest
/// list must follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessContinuity {
    /// The harness resumes its own session id.
    NativeResume,
    /// The harness writes a readable transcript StackSpirit can parse to display and seed.
    TranscriptRead,
    /// No API and no readable store: a new conversation seeded with an ASIF capsule.
    CapsuleSeed,
    /// The harness speaks MCP: it pulls the session itself and appends turns back.
    McpBridge,
}

impl HarnessContinuity {
    /// Returns the canonical snake_case wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NativeResume => "native_resume",
            Self::TranscriptRead => "transcript_read",
            Self::CapsuleSeed => "capsule_seed",
            Self::McpBridge => "mcp_bridge",
        }
    }

    /// Parses the canonical wire string; an unknown tier is an error.
    pub fn parse(value: &str) -> Result<Self, SpiritError> {
        match value {
            "native_resume" => Ok(Self::NativeResume),
            "transcript_read" => Ok(Self::TranscriptRead),
            "capsule_seed" => Ok(Self::CapsuleSeed),
            "mcp_bridge" => Ok(Self::McpBridge),
            _ => Err(SpiritError::invalid_input(
                "continuity",
                "unknown continuity tier",
            )),
        }
    }
}

impl std::fmt::Display for HarnessContinuity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Validates a manifest `continuity` list: no repeated tier, canonical order.
///
/// An empty list is valid and means the harness is display-only.
pub fn validate_continuity(tiers: &[HarnessContinuity]) -> Result<(), SpiritError> {
    for (index, tier) in tiers.iter().enumerate() {
        if tiers[..index].contains(tier) {
            return Err(SpiritError::invalid_input(
                "continuity",
                "must not repeat a tier",
            ));
        }
        if index > 0 && tiers[index - 1] > *tier {
            return Err(SpiritError::invalid_input(
                "continuity",
                "must be ordered native_resume, transcript_read, capsule_seed, mcp_bridge",
            ));
        }
    }
    Ok(())
}

/// The tier the UI states for a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityLevel {
    /// The harness resumes its own session.
    Native,
    /// The harness continues, but from StackSpirit-supplied context.
    WithContext,
    /// A new conversation is started with a context capsule.
    NewWithContext,
    /// No continuation: history is displayed only.
    DisplayOnly,
}

/// The sentence and level the chat/takeover affordance shows for a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuityAffordance {
    /// The strongest level the declared tiers support.
    pub level: ContinuityLevel,
    /// The exact label shown in the UI.
    pub label: &'static str,
    /// One plain-language explanation line.
    pub detail: &'static str,
}

impl ContinuityAffordance {
    /// Derives the affordance from a declared tier list.
    ///
    /// `native_resume` is the only tier that may say "Continues natively". A harness with
    /// `transcript_read` or `mcp_bridge` but no `native_resume` says "Continues with
    /// context". `capsule_seed` alone says "New conversation with context". No tier is
    /// honest: display only.
    #[must_use]
    pub fn for_tiers(tiers: &[HarnessContinuity]) -> Self {
        use HarnessContinuity::{CapsuleSeed, McpBridge, NativeResume, TranscriptRead};
        if tiers.contains(&NativeResume) {
            Self {
                level: ContinuityLevel::Native,
                label: "Continues natively",
                detail: "The harness resumes its own session.",
            }
        } else if tiers.contains(&McpBridge) || tiers.contains(&TranscriptRead) {
            Self {
                level: ContinuityLevel::WithContext,
                label: "Continues with context",
                detail: "The harness picks the session up from StackSpirit's history.",
            }
        } else if tiers.contains(&CapsuleSeed) {
            Self {
                level: ContinuityLevel::NewWithContext,
                label: "New conversation with context",
                detail: "A new conversation starts, seeded with a summary and the recent turns.",
            }
        } else {
            Self {
                level: ContinuityLevel::DisplayOnly,
                label: "History only",
                detail: "StackSpirit shows the history; this harness cannot continue it.",
            }
        }
    }
}

/// Continuity of an MCP-only client that is not a launchable harness.
///
/// Claude Desktop has no public session API and an opaque local store, which StackSpirit
/// does not scrape. It continues only through the `stackspirit mcp` bridge tools.
#[must_use]
pub fn mcp_client_continuity(client_id: &str) -> Vec<HarnessContinuity> {
    match client_id {
        "claude-desktop" => vec![HarnessContinuity::McpBridge],
        _ => Vec::new(),
    }
}
