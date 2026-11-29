//! Read-only live terminal view of a stock CLI session. A thin adapter: sanitizing,
//! bounds and argv safety live in `spirit_core::terminal`. Nothing is ever written to
//! the pane, and no file or environment variable is read.

use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::terminal::{TerminalSnapshot, TerminalViewer};
use tauri::State;

use crate::error::CommandResult;
use crate::state::AppState;

/// Captures the tmux pane of one session on the connected host.
#[tauri::command]
pub async fn session_terminal_read(
    state: State<'_, AppState>,
    session_id: String,
    scrollback: Option<u32>,
) -> CommandResult<TerminalSnapshot> {
    let host = state.active_host().ok_or_else(|| {
        SpiritError::new(
            SpiritErrorCode::Conflict,
            "connect to a host before opening a session terminal",
        )
    })?;
    state.client()?;
    let options = state.ssh_options(host.identity_file.clone());
    let remote = spirit_core::ssh::SshRemote::new(state.runner(), host.ssh.clone(), options);
    TerminalViewer::new(remote)
        .read(&session_id, scrollback)
        .await
}
