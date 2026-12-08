//! Take over, resume and release of a session's terminal.
//!
//! The runtime owns the real work (`stackspirit terminal takeover|resume|release`): it cancels
//! the automated turn, allocates the window, and syncs the native transcript back into the
//! session log. This module only builds the validated command and parses the JSON reply.

use serde::{Deserialize, Serialize};

use crate::error::SpiritError;
use crate::ssh::command::CommandSpec;
use crate::terminal::validate_target;

const ENGINE: &str = "stackspirit";

/// Which handoff to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffAction {
    /// Cancel the automated worker and respawn its slot with the stock CLI.
    TakeOver,
    /// Open a finished session in an idle slot, or an overflow window.
    Resume,
    /// Sync the transcript, release the lease and free the window.
    Release,
}

impl HandoffAction {
    fn subcommand(self) -> &'static str {
        match self {
            Self::TakeOver => "takeover",
            Self::Resume => "resume",
            Self::Release => "release",
        }
    }
}

/// The runtime's reply. Takeover/resume fill the window fields, release the sync fields.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HandoffResult {
    /// Session id.
    pub session_id: String,
    /// Fixed slot `1..N`; `None` for an overflow window or after a release.
    #[serde(default)]
    pub slot_index: Option<u32>,
    /// tmux window index (takeover/resume).
    #[serde(default)]
    pub window_index: Option<u32>,
    /// Whether the window is an `N+1…` overflow window.
    #[serde(default)]
    pub overflow: bool,
    /// Events synced into the session log (release).
    #[serde(default)]
    pub ingested: u64,
    /// Why part of the sync was skipped, when it was.
    #[serde(default)]
    pub note: Option<String>,
}

/// The remote argv for one handoff. Pure.
///
/// # Errors
/// `invalid_input` for an unsafe session id.
pub fn handoff_argv(action: HandoffAction, session_id: &str) -> Result<Vec<String>, SpiritError> {
    validate_target(session_id)?;
    Ok([
        ENGINE,
        "terminal",
        action.subcommand(),
        session_id,
        "--json",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect())
}

/// The same command as a local [`CommandSpec`].
///
/// # Errors
/// `invalid_input` for an unsafe session id.
pub fn handoff_local_spec(
    action: HandoffAction,
    session_id: &str,
) -> Result<CommandSpec, SpiritError> {
    let mut argv = handoff_argv(action, session_id)?;
    let program = argv.remove(0);
    Ok(CommandSpec::new(program, argv))
}

/// Parses the stdout of a handoff command.
///
/// # Errors
/// `parse` when the output is not a handoff document.
pub fn parse_handoff(stdout: &[u8]) -> Result<HandoffResult, SpiritError> {
    serde_json::from_slice(stdout).map_err(|error| SpiritError::parse("terminal handoff", error))
}
