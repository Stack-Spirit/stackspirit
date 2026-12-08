//! Human takeover, resume and release of a session in its managed tmux window.
//!
//! - [`takeover_terminal`] cancels the automated turn (through the lease move and the switch
//!   drain that [`crate::takeover`] performs), waits briefly for the headless run to finish and
//!   respawns the session's fixed slot window `1..N` with the stock interactive CLI.
//! - [`resume_terminal`] opens a finished session in an idle slot, or in an auto-closing
//!   overflow window `N+1…` when every slot hosts an automated worker. Automated workers never
//!   use `N+1…`.
//! - [`release_terminal`] ingests the new native transcript turns into `session_events`
//!   (idempotently through `native_events`), releases the lease and frees the window.
//!
//! Every window is addressed through the `session_terminals` row; nothing here types into a pane.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use stackspirit_protocol::{
    CancelToken, HarnessKind, NodeName, OrchestratorApp, Session, SessionId, Surface, SurfaceId, SurfaceKind,
    Timestamp, WorkerKind, WorkerState,
};
use stackspirit_store::{SessionTerminal, Store, TerminalMode};
use stackspirit_tmux::{MANAGED_SESSION, Tmux};

use crate::CoreError;
use crate::deps::Deps;
use crate::session::importer::{find_latest_transcript, scan_file};

use super::mirror::{MirrorCursor, mirror_entries};
use super::native::TranscriptEntry;
use super::opencode_host::parse_message_list;

/// How long a takeover waits for the headless run to flush its last event and exit.
pub const TAKEOVER_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);

/// The result of `terminal takeover` and `terminal resume`.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalHandoff {
    /// Session id.
    pub session_id: String,
    /// Fixed slot `1..N`, or `null` for an overflow window.
    pub slot_index: Option<u32>,
    /// tmux window index.
    pub window_index: u32,
    /// Always `interactive` after a successful handoff.
    pub mode: TerminalMode,
    /// Whether the window is an auto-closing overflow window.
    pub overflow: bool,
    /// The program the window runs (`claude`, `opencode` or `shell`).
    pub program: String,
    /// Native session id the CLI resumed, when the session had one.
    pub native_session_id: Option<String>,
    /// Handoff capsule written when the session switched owners.
    pub capsule_id: Option<String>,
    /// Whether an automated turn was cancelled.
    pub cancelled_turn: bool,
}

/// The result of `terminal release`.
#[derive(Debug, Clone, Serialize)]
pub struct TerminalRelease {
    /// Session id.
    pub session_id: String,
    /// Events appended to `session_events`.
    pub ingested: u64,
    /// Transcript entries that were already known.
    pub duplicates: u64,
    /// Whether the lease was released.
    pub lease_released: bool,
    /// Whether an overflow window was closed.
    pub overflow_closed: bool,
    /// The slot that became idle, when the window was a fixed slot.
    pub slot_index: Option<u32>,
    /// Why nothing could be ingested, when that is the case.
    pub note: Option<String>,
}

/// The stock interactive command of a harness. A session without a native id starts fresh.
pub fn interactive_argv(harness: Option<HarnessKind>, native: Option<&str>) -> (String, Vec<String>) {
    match (harness, native) {
        (Some(HarnessKind::ClaudeCode), Some(id)) => {
            ("claude".into(), vec!["claude".into(), "--resume".into(), id.into()])
        }
        (Some(HarnessKind::ClaudeCode), None) => ("claude".into(), vec!["claude".into()]),
        (Some(HarnessKind::Opencode), Some(id)) => (
            "opencode".into(),
            vec!["opencode".into(), "--session".into(), id.into()],
        ),
        (Some(HarnessKind::Opencode), None) => ("opencode".into(), vec!["opencode".into()]),
        _ => {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|shell| shell.starts_with('/'))
                .unwrap_or_else(|| "/bin/sh".to_owned());
            ("shell".into(), vec![shell])
        }
    }
}

fn surface_kind(harness: Option<HarnessKind>) -> SurfaceKind {
    match harness {
        Some(HarnessKind::ClaudeCode) => SurfaceKind::ClaudeCode,
        Some(HarnessKind::Opencode) => SurfaceKind::Opencode,
        _ => SurfaceKind::Chat,
    }
}

fn app_for(harness: HarnessKind) -> Option<OrchestratorApp> {
    match harness {
        HarnessKind::ClaudeCode => Some(OrchestratorApp::ClaudeCode),
        HarnessKind::Opencode => Some(OrchestratorApp::Opencode),
        _ => None,
    }
}

fn session_harness(session: &Session) -> Option<HarnessKind> {
    session.executor.as_ref().map(|executor| executor.harness)
}

fn terminal_surface(deps: &Deps, kind: SurfaceKind, now: Timestamp) -> Surface {
    Surface {
        id: SurfaceId::new(),
        kind,
        node: deps.node.clone(),
        holder: "terminal".to_owned(),
        app: None,
        cwd: None,
        metadata: serde_json::json!({}),
        created_at: now,
        last_seen_at: now,
    }
}

fn worktree(session: &Session) -> Result<PathBuf, CoreError> {
    let cwd = PathBuf::from(&session.cwd);
    if !cwd.is_dir() {
        return Err(CoreError::NotFound(format!(
            "the worktree of session {} is gone ({})",
            session.id, session.cwd
        )));
    }
    Ok(cwd)
}

fn title_for(session: &Session, slot: Option<u32>) -> String {
    let label = session.job_id.as_ref().map_or_else(
        || session.id.as_str().chars().take(12).collect::<String>(),
        ToString::to_string,
    );
    match slot {
        Some(slot) => format!("{slot}:{label} (you)"),
        None => format!("{label} (you)"),
    }
}

fn has_open_run(store: &Store, session: &SessionId) -> Result<bool, CoreError> {
    Ok(store
        .open_runs()?
        .iter()
        .any(|run| run.session_id.as_ref() == Some(session)))
}

fn wait_for_run_exit(store: &Store, session: &SessionId, limit: Duration) -> Result<bool, CoreError> {
    let deadline = Instant::now() + limit;
    loop {
        if !has_open_run(store, session)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(POLL);
    }
}

fn native_of(store: &Store, session: &Session) -> Result<Option<String>, CoreError> {
    Ok(match session_harness(session) {
        Some(harness) => store.native_for(&session.id, harness)?,
        None => None,
    })
}

fn row_tmux(row: &SessionTerminal) -> Result<Tmux, CoreError> {
    if row.tmux_session != MANAGED_SESSION {
        return Err(CoreError::Invalid(format!(
            "terminal session {:?} is not the managed {MANAGED_SESSION} session",
            row.tmux_session
        )));
    }
    Ok(Tmux::in_private_dir(row.tmux_socket.clone(), row.tmux_tmpdir.clone())?)
}

/// Takes a running (or watched) session over in its fixed slot window.
pub fn takeover_terminal(
    deps: &Deps,
    store: &Store,
    session_id: &SessionId,
    cancel: &CancelToken,
) -> Result<TerminalHandoff, CoreError> {
    let session = store.require_session(session_id)?;
    let row = store.session_terminal(session_id)?.ok_or_else(|| {
        CoreError::NotFound(format!(
            "session {session_id} has no managed terminal; use `terminal resume`"
        ))
    })?;
    let Some(slot) = row.slot_index else {
        return Err(CoreError::Refused(format!(
            "session {session_id} already has an overflow window; attach to it instead"
        )));
    };
    let cwd = worktree(&session)?;
    let harness = session_harness(&session);
    let was_running = has_open_run(store, session_id)?;
    // Cancel the headless turn first: the token stops an in-process turn at once, the lease
    // move revokes the automated writer and the switch drain interrupts a supervised run.
    cancel.cancel();
    let report = super::takeover(
        deps,
        store,
        session_id,
        &terminal_surface(deps, surface_kind(harness), deps.clock.now()),
        deps.clock.now(),
    )?;
    if was_running {
        wait_for_run_exit(store, session_id, TAKEOVER_WAIT)?;
    }
    let native = native_of(store, &session)?;
    let (program, argv) = interactive_argv(harness, native.as_deref());
    let window = deps
        .windows
        .assign_slot(slot, &title_for(&session, Some(slot)), &argv, Some(&cwd))?;
    store.upsert_session_terminal(&SessionTerminal {
        run_id: None,
        node: deps.node.as_str().to_owned(),
        slot_index: Some(slot),
        tmux_window_id: window.window_id,
        window_index: window.window_index,
        mode: TerminalMode::Interactive,
        updated_at: deps.clock.now(),
        ..row
    })?;
    Ok(TerminalHandoff {
        session_id: session_id.to_string(),
        slot_index: Some(slot),
        window_index: window.window_index,
        mode: TerminalMode::Interactive,
        overflow: false,
        program,
        native_session_id: native,
        capsule_id: report.capsule_id.map(|id| id.to_string()),
        cancelled_turn: was_running,
    })
}

/// Opens a finished session in an idle slot, or in an overflow window when none is idle.
pub fn resume_terminal(deps: &Deps, store: &Store, session_id: &SessionId) -> Result<TerminalHandoff, CoreError> {
    let session = store.require_session(session_id)?;
    if has_open_run(store, session_id)? {
        return Err(CoreError::Refused(format!(
            "session {session_id} is still running; use `terminal takeover`"
        )));
    }
    let cwd = worktree(&session)?;
    let harness = session_harness(&session);
    let native = native_of(store, &session)?;
    let (program, argv) = interactive_argv(harness, native.as_deref());
    let scope = deps
        .windows
        .managed_scope()
        .ok_or(CoreError::Refused("this node has no managed tmux server".to_owned()))?;
    let slots = deps.config.node.max_workers;
    deps.windows.ensure_slots(slots)?;

    let node: &NodeName = &deps.node;
    let busy: Vec<u32> = store
        .list_workers(node)?
        .into_iter()
        .filter(|worker| {
            worker.kind == WorkerKind::Worker && (worker.run_id.is_some() || worker.state == WorkerState::Busy)
        })
        .map(|worker| worker.slot)
        .collect();
    // A slot also counts as busy while another human session holds it interactively.
    let held: Vec<u32> = store
        .list_session_terminals()?
        .into_iter()
        .filter(|row| {
            row.node == node.as_str() && row.mode == TerminalMode::Interactive && row.session_id != *session_id
        })
        .filter_map(|row| row.slot_index)
        .collect();
    let idle = (1..=slots).find(|slot| !busy.contains(slot) && !held.contains(slot));

    let (window, slot_index) = match idle {
        Some(slot) => {
            let window = deps
                .windows
                .assign_slot(slot, &title_for(&session, Some(slot)), &argv, Some(&cwd))?;
            store.delete_stale_slot_terminals(node.as_str(), slot, session_id)?;
            (window, Some(slot))
        }
        None => {
            let window = deps
                .windows
                .open_overflow_window(slots, &title_for(&session, None), &argv, Some(&cwd))?;
            (window, None)
        }
    };
    let harness_kind = surface_kind(harness);
    let report = super::takeover(
        deps,
        store,
        session_id,
        &terminal_surface(deps, harness_kind, deps.clock.now()),
        deps.clock.now(),
    )?;
    store.upsert_session_terminal(&SessionTerminal {
        session_id: session_id.clone(),
        run_id: None,
        node: node.as_str().to_owned(),
        slot_index,
        tmux_socket: scope.socket,
        tmux_tmpdir: scope.tmpdir.display().to_string(),
        tmux_session: scope.session,
        tmux_window_id: window.window_id,
        window_index: window.window_index,
        mode: TerminalMode::Interactive,
        updated_at: deps.clock.now(),
    })?;
    Ok(TerminalHandoff {
        session_id: session_id.to_string(),
        slot_index,
        window_index: window.window_index,
        mode: TerminalMode::Interactive,
        overflow: slot_index.is_none(),
        program,
        native_session_id: native,
        capsule_id: report.capsule_id.map(|id| id.to_string()),
        cancelled_turn: false,
    })
}

fn claude_config_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(root));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude"))
}

/// Reads the transcript of the stock CLI as normalized entries, plus the native id it found.
fn read_native_transcript(
    deps: &Deps,
    session: &Session,
    harness: HarnessKind,
    known: Option<&str>,
    cwd: &Path,
) -> Result<(Vec<TranscriptEntry>, Option<String>), CoreError> {
    match harness {
        HarnessKind::ClaudeCode => {
            let Some(root) = claude_config_root() else {
                return Ok((Vec::new(), known.map(str::to_owned)));
            };
            let known_path = known
                .map(|id| {
                    root.join("projects")
                        .join(crate::session::importer::mangle_cwd(cwd))
                        .join(format!("{id}.jsonl"))
                })
                .filter(|path| path.is_file());
            let Some(path) = known_path.or_else(|| find_latest_transcript(&root, cwd)) else {
                return Ok((Vec::new(), known.map(str::to_owned)));
            };
            let native = path.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned);
            let mut entries = scan_file(&path)?;
            for entry in &mut entries {
                if entry.native_session.is_none() {
                    entry.native_session.clone_from(&native);
                }
            }
            Ok((entries, native))
        }
        HarnessKind::Opencode => {
            let Some(id) = known else {
                return Ok((Vec::new(), None));
            };
            let output = deps.cmd.run(&crate::deps::CommandSpec {
                shell: None,
                argv: vec!["opencode".to_owned(), "export".to_owned(), id.to_owned()],
                cwd: Some(cwd.to_path_buf()),
                env: Vec::new(),
                timeout: Duration::from_secs(30),
            })?;
            if output.exit_code != Some(0) {
                return Err(CoreError::Command(format!(
                    "`opencode export` for session {} failed",
                    session.id
                )));
            }
            let text = output.text();
            // Anything before the first JSON object is a banner, not data.
            let json = text.find(['{', '[']).map_or("", |start| &text[start..]);
            let value: serde_json::Value = serde_json::from_str(json)
                .map_err(|error| CoreError::Invalid(format!("opencode export is not JSON: {error}")))?;
            let mut entries = parse_message_list(&value);
            for entry in &mut entries {
                if entry.native_session.is_none() {
                    entry.native_session = Some(id.to_owned());
                }
            }
            Ok((entries, Some(id.to_owned())))
        }
        _ => Ok((Vec::new(), known.map(str::to_owned))),
    }
}

/// Ends a human terminal session: syncs the transcript, drops the lease and frees the window.
pub fn release_terminal(deps: &Deps, store: &Store, session_id: &SessionId) -> Result<TerminalRelease, CoreError> {
    let session = store.require_session(session_id)?;
    let row = store
        .session_terminal(session_id)?
        .ok_or_else(|| CoreError::NotFound(format!("session {session_id} has no managed terminal")))?;
    let harness = session_harness(&session);
    let mut release = TerminalRelease {
        session_id: session_id.to_string(),
        ingested: 0,
        duplicates: 0,
        lease_released: false,
        overflow_closed: false,
        slot_index: None,
        note: None,
    };

    // 1. Ingest while the terminal still owns the session, so the owner fence passes.
    if let Some(harness) = harness {
        if let (Some(app), cwd) = (app_for(harness), PathBuf::from(&session.cwd)) {
            {
                let known = store.native_for(session_id, harness)?;
                match read_native_transcript(deps, &session, harness, known.as_deref(), &cwd) {
                    Ok((entries, native)) => {
                        if let Some(native) = native.as_deref() {
                            store.upsert_native(session_id, harness, native, &deps.node, session.last_seq)?;
                        }
                        let mut cursor = MirrorCursor {
                            last_native_id: None,
                            updated_at: deps.clock.now(),
                        };
                        let report = mirror_entries(deps, store, session_id, app, &entries, &mut cursor)?;
                        release.ingested = report.events;
                        release.duplicates = report.duplicates;
                    }
                    Err(error) => release.note = Some(format!("transcript not ingested: {error}")),
                }
            }
        }
    }

    // 2. Drop the lease this terminal holds.
    if let Some(owner) = store.ownership(session_id)? {
        release.lease_released = store.release_lease_hash(session_id, &owner.lease.token)?;
    }

    // 3. Free the window.
    match row.slot_index {
        Some(slot) => {
            let idle = vec!["sh".to_owned(), "-c".to_owned(), "exec cat".to_owned()];
            deps.windows.assign_slot(slot, &format!("{slot}:idle"), &idle, None)?;
            // The slot is idle again; the session no longer owns a window.
            store.delete_session_terminal(session_id)?;
            release.slot_index = Some(slot);
        }
        None => {
            if let Ok(tmux) = row_tmux(&row) {
                release.overflow_closed = tmux.kill_managed_window(&row.tmux_window_id).is_ok();
            }
            store.delete_session_terminal(session_id)?;
        }
    }
    Ok(release)
}
