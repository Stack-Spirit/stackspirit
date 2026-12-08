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

// ---- Embedded terminal (portable-pty + xterm.js) -------------------------------------

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use spirit_core::terminal::{
    AttachTransport, TerminalEvent, TerminalManager, TerminalMode, TerminalOpened,
    TerminalSessionInfo, parse_terminal_info, validate_target,
};
use tauri::{AppHandle, Emitter};

/// Event name carrying [`TerminalEvent`] payloads (base64 output chunks and exit).
pub const TERMINAL_EVENT: &str = "spirit://terminal";

/// The one terminal manager, created at startup and closed at app exit.
pub struct TerminalRuntime {
    manager: Arc<TerminalManager>,
}

impl TerminalRuntime {
    /// Builds the runtime; events are emitted to the renderer on [`TERMINAL_EVENT`].
    pub fn new(app: AppHandle) -> Self {
        let manager = TerminalManager::new(move |event: TerminalEvent| {
            // Payload bytes are terminal output and are never logged.
            let _ = app.emit(TERMINAL_EVENT, &event);
        });
        Self {
            manager: Arc::new(manager),
        }
    }

    /// Opens a validated command (a harness login) in an interactive embedded terminal.
    pub async fn open_command(
        &self,
        spec: spirit_core::ssh::command::CommandSpec,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalOpened, SpiritError> {
        let manager = Arc::clone(&self.manager);
        tauri::async_runtime::spawn_blocking(move || manager.open_command(&spec, cols, rows))
            .await
            .map_err(|error| SpiritError::new(SpiritErrorCode::Internal, error.to_string()))?
    }

    /// Kills every live PTY child (app shutdown).
    pub fn close_all(&self) {
        self.manager.close_all();
    }
}

/// Where the session's terminal lives.
#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalLocation {
    /// The connected VPS host (default).
    #[default]
    Remote,
    /// This Mac.
    Local,
}

fn transport(state: &AppState, location: TerminalLocation) -> Result<AttachTransport, SpiritError> {
    match location {
        TerminalLocation::Local => Ok(AttachTransport::Local),
        TerminalLocation::Remote => {
            let host = state.active_host().ok_or_else(|| {
                SpiritError::new(
                    SpiritErrorCode::Conflict,
                    "connect to a host before opening a session terminal",
                )
            })?;
            state.client()?;
            Ok(AttachTransport::Remote {
                target: host.ssh.clone(),
                options: state.ssh_options(host.identity_file.clone()),
            })
        }
    }
}

async fn fetch_info(
    state: &AppState,
    transport: &AttachTransport,
    session_id: &str,
) -> Result<TerminalSessionInfo, SpiritError> {
    validate_target(session_id)?;
    let argv: Vec<String> = ["stackspirit", "terminal", "info", session_id, "--json"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let output = match transport {
        AttachTransport::Remote { target, options } => {
            spirit_core::ssh::SshRemote::new(state.runner(), target.clone(), options.clone())
                .run(&argv)
                .await?
        }
        AttachTransport::Local => {
            let spec =
                spirit_core::ssh::command::CommandSpec::new(argv[0].clone(), argv[1..].to_vec());
            state.runner().run(&spec).await?
        }
    };
    if !output.success() {
        return Err(SpiritError::not_found("terminal for this session")
            .with_hint("The session has no managed terminal window on the server."));
    }
    parse_terminal_info(&output.stdout)
}

/// What the renderer needs to decide between a live terminal and a transcript replay.
#[tauri::command]
pub async fn terminal_info(
    state: State<'_, AppState>,
    session_id: String,
    location: Option<TerminalLocation>,
) -> CommandResult<TerminalSessionInfo> {
    let transport = transport(&state, location.unwrap_or_default())?;
    fetch_info(&state, &transport, &session_id).await
}

/// Opens an embedded terminal and starts streaming on [`TERMINAL_EVENT`].
#[tauri::command]
pub async fn terminal_open(
    state: State<'_, AppState>,
    runtime: State<'_, TerminalRuntime>,
    session_id: String,
    mode: TerminalMode,
    cols: u16,
    rows: u16,
    location: Option<TerminalLocation>,
) -> CommandResult<TerminalOpened> {
    let transport = transport(&state, location.unwrap_or_default())?;
    let info = fetch_info(&state, &transport, &session_id).await?;
    if !info.alive {
        return Err(SpiritError::new(
            SpiritErrorCode::Conflict,
            "the session's terminal window is no longer running",
        ));
    }
    let manager = Arc::clone(&runtime.manager);
    let opened = tauri::async_runtime::spawn_blocking(move || {
        manager.open(&transport, &info, mode, cols, rows)
    })
    .await
    .map_err(|error| SpiritError::new(SpiritErrorCode::Internal, error.to_string()))??;
    Ok(opened)
}

/// Sends base64-encoded input bytes. Rejected for a read-only terminal.
#[tauri::command]
pub fn terminal_write(
    runtime: State<'_, TerminalRuntime>,
    terminal_id: String,
    data: String,
) -> CommandResult<()> {
    let bytes = STANDARD
        .decode(data.as_bytes())
        .map_err(|_| SpiritError::invalid_input("data", "not valid base64"))?;
    runtime.manager.write(&terminal_id, &bytes)
}

/// Resizes the PTY so `SIGWINCH` reaches remote tmux.
#[tauri::command]
pub fn terminal_resize(
    runtime: State<'_, TerminalRuntime>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> CommandResult<()> {
    runtime.manager.resize(&terminal_id, cols, rows)
}

/// Closes one terminal. Idempotent.
#[tauri::command]
pub fn terminal_close(
    runtime: State<'_, TerminalRuntime>,
    terminal_id: String,
) -> CommandResult<()> {
    runtime.manager.close(&terminal_id);
    Ok(())
}

/// Runs `stackspirit terminal takeover|resume|release` for a session and returns the runtime's
/// reply. The renderer then reopens its PTY in the new mode.
#[tauri::command]
pub async fn terminal_handoff(
    state: State<'_, AppState>,
    session_id: String,
    action: spirit_core::terminal::HandoffAction,
    location: Option<TerminalLocation>,
) -> CommandResult<spirit_core::terminal::HandoffResult> {
    let transport = transport(&state, location.unwrap_or_default())?;
    let argv = spirit_core::terminal::handoff_argv(action, &session_id)?;
    let output = match &transport {
        AttachTransport::Remote { target, options } => {
            spirit_core::ssh::SshRemote::new(state.runner(), target.clone(), options.clone())
                .run(&argv)
                .await?
        }
        AttachTransport::Local => {
            state
                .runner()
                .run(&spirit_core::terminal::handoff_local_spec(
                    action,
                    &session_id,
                )?)
                .await?
        }
    };
    if !output.success() {
        return Err(SpiritError::new(
            SpiritErrorCode::Conflict,
            "the server could not hand the terminal over",
        )
        .with_hint("Check that the session still exists and its worktree is present."));
    }
    spirit_core::terminal::parse_handoff(&output.stdout)
}
