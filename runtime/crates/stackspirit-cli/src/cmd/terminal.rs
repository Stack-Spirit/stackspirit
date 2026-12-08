//! `stackspirit terminal info|attach`: resolve a session's managed tmux window.
//!
//! The target comes from the `session_terminals` table, never from guessing a window name.
//! `info` reports only ids, indexes and booleans; `attach` re-checks `@stackspirit=1` on the
//! window before it execs tmux, so a recycled or foreign window is never attached.

use std::process::Command;

use serde::Serialize;
use stackspirit_protocol::SessionId;
use stackspirit_store::{SessionTerminal, TerminalMode};
use stackspirit_tmux::{MANAGED_SESSION, Tmux};

use crate::cli::{TerminalAttachArgs, TerminalCommand, TerminalInfoArgs, TerminalSessionArgs};
use crate::{CliError, Ctx, IoStreams};

/// The `terminal info --json` document. It never carries secrets or filesystem paths.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalInfo {
    /// Session id.
    pub session_id: String,
    /// Node that hosts the tmux server.
    pub node: String,
    /// Fixed worker slot, or `null` for an overflow window.
    pub slot_index: Option<u32>,
    /// tmux window index.
    pub window_index: u32,
    /// `watch` or `interactive`.
    pub mode: TerminalMode,
    /// The window still exists, is managed and its process is running.
    pub alive: bool,
    /// A human may take the live window over (attach interactively).
    pub can_takeover: bool,
    /// The process is gone, so a human may resume the session in a terminal.
    pub can_resume: bool,
    /// The command that attaches to this terminal.
    pub attach_hint: String,
}

/// Runs `stackspirit terminal`.
pub fn run(ctx: &Ctx, io: &mut dyn IoStreams, command: &TerminalCommand) -> Result<i32, CliError> {
    match command {
        TerminalCommand::Info(args) => info(ctx, io, args),
        TerminalCommand::Attach(args) => attach(ctx, io, args),
        TerminalCommand::Takeover(args) => handoff(ctx, io, args, Handoff::Takeover),
        TerminalCommand::Resume(args) => handoff(ctx, io, args, Handoff::Resume),
        TerminalCommand::Release(args) => release(ctx, io, args),
    }
}

#[derive(Clone, Copy)]
enum Handoff {
    Takeover,
    Resume,
}

fn handoff(ctx: &Ctx, io: &mut dyn IoStreams, args: &TerminalSessionArgs, kind: Handoff) -> Result<i32, CliError> {
    use stackspirit_core::surface::terminal_handoff::{resume_terminal, takeover_terminal};
    let id = SessionId::parse(&args.session_id)?;
    let store = ctx.store()?;
    let result = match kind {
        Handoff::Takeover => takeover_terminal(ctx.deps(), &store, &id, &stackspirit_protocol::CancelToken::default())?,
        Handoff::Resume => resume_terminal(ctx.deps(), &store, &id)?,
    };
    if ctx.json() {
        crate::output::print_json(io, &result)?;
        return Ok(0);
    }
    match result.slot_index {
        Some(slot) => writeln!(
            io.out(),
            "session {id} is interactive in slot {slot} ({})",
            result.program
        )?,
        None => writeln!(
            io.out(),
            "session {id} is interactive in overflow window {} ({})",
            result.window_index,
            result.program
        )?,
    }
    Ok(0)
}

fn release(ctx: &Ctx, io: &mut dyn IoStreams, args: &TerminalSessionArgs) -> Result<i32, CliError> {
    let id = SessionId::parse(&args.session_id)?;
    let store = ctx.store()?;
    let result = stackspirit_core::surface::terminal_handoff::release_terminal(ctx.deps(), &store, &id)?;
    if ctx.json() {
        crate::output::print_json(io, &result)?;
        return Ok(0);
    }
    writeln!(io.out(), "released session {id} ({} turns synced)", result.ingested)?;
    if let Some(note) = &result.note {
        writeln!(io.out(), "note: {note}")?;
    }
    Ok(0)
}

fn resolve(ctx: &Ctx, raw: &str) -> Result<SessionTerminal, CliError> {
    let id = SessionId::parse(raw)?;
    let store = ctx.fleet_store()?;
    store
        .session_terminal(&id)?
        .ok_or_else(|| CliError::NotFound(format!("session {id} has no managed terminal")))
}

fn tmux_for(row: &SessionTerminal) -> Result<Tmux, CliError> {
    if row.tmux_session != MANAGED_SESSION {
        return Err(CliError::Invalid(format!(
            "terminal session {:?} is not the managed {MANAGED_SESSION} session",
            row.tmux_session
        )));
    }
    Tmux::in_private_dir(row.tmux_socket.clone(), row.tmux_tmpdir.clone())
        .map_err(|error| CliError::Core(stackspirit_core::CoreError::Tmux(error)))
}

/// Builds the info document for a row against live tmux state.
pub fn info_for(row: &SessionTerminal) -> TerminalInfo {
    let state = tmux_for(row)
        .ok()
        .and_then(|tmux| tmux.managed_window_state(&row.tmux_window_id).ok().flatten());
    let window_there = state.as_ref().is_some_and(|state| state.tagged);
    let alive = state.as_ref().is_some_and(|state| state.tagged && !state.pane_dead);
    let flag = match row.mode {
        TerminalMode::Watch => "--readonly",
        TerminalMode::Interactive => "--interactive",
    };
    TerminalInfo {
        session_id: row.session_id.to_string(),
        node: row.node.clone(),
        slot_index: row.slot_index,
        window_index: row.window_index,
        mode: row.mode,
        alive,
        can_takeover: alive,
        can_resume: !alive,
        attach_hint: if window_there || alive {
            format!("stackspirit terminal attach {} {flag}", row.session_id)
        } else {
            format!("stackspirit session chat {}", row.session_id)
        },
    }
}

fn info(ctx: &Ctx, io: &mut dyn IoStreams, args: &TerminalInfoArgs) -> Result<i32, CliError> {
    let row = resolve(ctx, &args.session_id)?;
    let info = info_for(&row);
    if ctx.json() {
        crate::output::print_json(io, &info)?;
        return Ok(0);
    }
    let out = io.out();
    writeln!(out, "session:      {}", info.session_id)?;
    writeln!(out, "node:         {}", info.node)?;
    match info.slot_index {
        Some(slot) => writeln!(out, "slot:         {slot}")?,
        None => writeln!(out, "slot:         overflow")?,
    }
    writeln!(out, "window:       {}", info.window_index)?;
    writeln!(out, "mode:         {}", info.mode.as_str())?;
    writeln!(out, "alive:        {}", info.alive)?;
    writeln!(out, "attach:       {}", info.attach_hint)?;
    Ok(0)
}

fn attach(ctx: &Ctx, io: &mut dyn IoStreams, args: &TerminalAttachArgs) -> Result<i32, CliError> {
    let row = resolve(ctx, &args.session_id)?;
    let tmux = tmux_for(&row)?;
    let managed = tmux
        .is_managed_window(&row.tmux_window_id)
        .map_err(|error| CliError::Core(stackspirit_core::CoreError::Tmux(error)))?;
    if !managed {
        return Err(CliError::NotFound(format!(
            "window {} is gone or is not tagged @stackspirit=1; refusing to attach",
            row.tmux_window_id
        )));
    }
    let readonly = if args.interactive {
        false
    } else {
        args.readonly || row.mode == TerminalMode::Watch
    };
    let argv = tmux
        .attach_window_argv(&row.tmux_session, &row.tmux_window_id, readonly)
        .map_err(|error| CliError::Core(stackspirit_core::CoreError::Tmux(error)))?;
    if args.dry_run {
        writeln!(io.out(), "{}", argv.join(" "))?;
        return Ok(0);
    }
    exec_or_run(&argv)
}

#[cfg(unix)]
fn exec_or_run(argv: &[String]) -> Result<i32, CliError> {
    use std::os::unix::process::CommandExt;
    // `exec` only returns on failure.
    let error = Command::new(&argv[0]).args(&argv[1..]).exec();
    Err(CliError::Io(error))
}

#[cfg(not(unix))]
fn exec_or_run(argv: &[String]) -> Result<i32, CliError> {
    let status = Command::new(&argv[0]).args(&argv[1..]).status()?;
    Ok(status.code().unwrap_or(1))
}
