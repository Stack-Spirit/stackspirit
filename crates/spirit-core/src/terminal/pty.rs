//! The embedded terminal manager: real PTYs, raw byte streaming.
//!
//! A terminal is `stackspirit terminal attach <session_id> --readonly|--interactive`
//! spawned inside a `portable-pty`, either directly (a local Mac session) or through
//! `ssh -tt` (a remote VPS session). Rules:
//!
//! - **Argv only.** The session id is validated and every element is passed as one argv
//!   element; there is never a local shell. No secret is read, logged or put on argv.
//! - **Read-only is enforced twice.** `--readonly` makes tmux ignore input, and
//!   [`TerminalManager::write`] rejects every byte while the terminal is `ReadOnly`.
//! - **Bounded.** Output is read in [`READ_CHUNK_BYTES`] chunks and handed to the sink
//!   through a bounded channel of [`CHANNEL_DEPTH`] chunks; a slow renderer therefore
//!   stalls the PTY reader (tmux/ssh back-pressure) instead of growing memory.
//! - **Clean teardown.** `close` and `close_all` kill the child and drop the PTY.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};

use super::viewer::validate_target;
use crate::error::{SpiritError, SpiritErrorCode};
use crate::ssh::command::{CommandSpec, ENGINE_BINARY};
use crate::ssh::{SshOptions, SshTarget, ssh_command_with_pty};

/// Bytes read from the PTY per chunk.
pub const READ_CHUNK_BYTES: usize = 16 * 1024;
/// Chunks buffered between the PTY reader and the sink before the reader blocks.
pub const CHANNEL_DEPTH: usize = 64;
/// Largest accepted terminal dimension.
pub const MAX_DIMENSION: u16 = 1000;
/// Most bytes accepted by one `write`.
pub const MAX_WRITE_BYTES: usize = 64 * 1024;
/// Most live terminals at once.
pub const MAX_TERMINALS: usize = 16;

/// Whether the human may type into the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalMode {
    /// Output only. `write` is rejected.
    ReadOnly,
    /// Input is forwarded to the session.
    Interactive,
}

impl TerminalMode {
    fn flag(self) -> &'static str {
        match self {
            Self::ReadOnly => "--readonly",
            Self::Interactive => "--interactive",
        }
    }
}

/// What `open` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpened {
    /// Handle for `write`, `resize` and `close`.
    pub terminal_id: String,
    /// Fixed worker slot, or `None` for an overflow window.
    pub slot_index: Option<u32>,
    /// tmux window index.
    pub window_index: u32,
    /// The mode the terminal was opened in.
    pub mode: TerminalMode,
}

/// The `stackspirit terminal info --json` document (ids, indexes and booleans only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSessionInfo {
    /// Session id.
    pub session_id: String,
    /// Node that hosts tmux.
    pub node: String,
    /// Fixed worker slot, or `None` for an overflow window.
    pub slot_index: Option<u32>,
    /// tmux window index.
    pub window_index: u32,
    /// `watch` or `interactive`.
    pub mode: String,
    /// The window exists and its process is running.
    pub alive: bool,
    /// A human may take the live window over.
    pub can_takeover: bool,
    /// The process is gone; the session may be resumed in a terminal.
    pub can_resume: bool,
    /// The command that attaches to this terminal.
    pub attach_hint: String,
}

/// Parses the stdout of `terminal info --json`.
///
/// # Errors
/// `parse` when the document is not a terminal info object.
pub fn parse_terminal_info(stdout: &[u8]) -> Result<TerminalSessionInfo, SpiritError> {
    serde_json::from_slice(stdout).map_err(|error| SpiritError::parse("terminal info", error))
}

/// A streamed terminal event. `data` is base64 of raw PTY bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// A chunk of raw output.
    Data {
        /// Terminal handle.
        terminal_id: String,
        /// Monotonic chunk number, starting at 0.
        seq: u64,
        /// Base64 (standard alphabet) of the raw bytes.
        data: String,
    },
    /// The attach process ended. No further events follow for this terminal.
    Exit {
        /// Terminal handle.
        terminal_id: String,
        /// Exit code when known.
        code: Option<i32>,
    },
}

/// Receives streamed events. Called from a dedicated thread; keep it quick.
pub trait TerminalSink: Send + Sync + 'static {
    /// Delivers one event.
    fn emit(&self, event: TerminalEvent);
}

impl<F: Fn(TerminalEvent) + Send + Sync + 'static> TerminalSink for F {
    fn emit(&self, event: TerminalEvent) {
        self(event);
    }
}

/// Where the attach command runs.
#[derive(Debug, Clone)]
pub enum AttachTransport {
    /// `stackspirit` on this Mac.
    Local,
    /// `ssh -tt` to the remote host that runs `stackspirit`.
    Remote {
        /// SSH destination.
        target: SshTarget,
        /// SSH options (known_hosts, identity file, keepalive).
        options: SshOptions,
    },
}

fn clamp_dim(name: &str, value: u16) -> Result<u16, SpiritError> {
    if value == 0 || value > MAX_DIMENSION {
        return Err(SpiritError::invalid_input(
            name,
            format!("must be between 1 and {MAX_DIMENSION}"),
        ));
    }
    Ok(value)
}

/// Builds the validated attach command. Pure: nothing is spawned.
///
/// # Errors
/// `invalid_input` for a bad session id or SSH target.
pub fn attach_spec(
    transport: &AttachTransport,
    session_id: &str,
    mode: TerminalMode,
) -> Result<CommandSpec, SpiritError> {
    validate_target(session_id)?;
    let remote_argv = vec![
        ENGINE_BINARY.to_owned(),
        "terminal".to_owned(),
        "attach".to_owned(),
        session_id.to_owned(),
        mode.flag().to_owned(),
    ];
    match transport {
        AttachTransport::Local => {
            let mut argv = remote_argv;
            let program = argv.remove(0);
            Ok(CommandSpec::new(program, argv))
        }
        AttachTransport::Remote { target, options } => ssh_command_with_pty(
            target,
            options,
            &remote_argv,
            // The attach lives as long as the terminal; the PTY owns its lifetime.
            Duration::from_secs(u64::from(u32::MAX)),
        ),
    }
}

struct Entry {
    mode: TerminalMode,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

type Terminals = Arc<Mutex<HashMap<String, Entry>>>;

enum Chunk {
    Bytes(Vec<u8>),
    Eof,
}

/// Owns every live embedded terminal.
pub struct TerminalManager {
    terminals: Terminals,
    sink: Arc<dyn TerminalSink>,
}

impl std::fmt::Debug for TerminalManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalManager")
            .field("live", &self.live_count())
            .finish_non_exhaustive()
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn lock(terminals: &Terminals) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
    terminals
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn internal(context: &str, error: impl std::fmt::Display) -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Internal,
        format!("terminal {context}: {error}"),
    )
}

impl TerminalManager {
    /// Builds a manager that delivers output and exit events to `sink`.
    #[must_use]
    pub fn new(sink: impl TerminalSink) -> Self {
        Self {
            terminals: Arc::new(Mutex::new(HashMap::new())),
            sink: Arc::new(sink),
        }
    }

    /// Number of live terminals.
    #[must_use]
    pub fn live_count(&self) -> usize {
        lock(&self.terminals).len()
    }

    /// Attaches to a session's managed terminal and starts streaming.
    ///
    /// `info` comes from `terminal info --json` (see [`parse_terminal_info`]); it supplies
    /// the slot and window indexes returned to the caller.
    ///
    /// # Errors
    /// `invalid_input` for a bad id or size, `conflict` when too many terminals are open,
    /// `internal` when the PTY cannot be created or the child cannot be spawned.
    pub fn open(
        &self,
        transport: &AttachTransport,
        info: &TerminalSessionInfo,
        mode: TerminalMode,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalOpened, SpiritError> {
        let cols = clamp_dim("cols", cols)?;
        let rows = clamp_dim("rows", rows)?;
        let spec = attach_spec(transport, &info.session_id, mode)?;
        self.open_spec(&spec, info.slot_index, info.window_index, mode, cols, rows)
    }

    /// Runs an arbitrary validated command (for example a harness sign-in) in an
    /// interactive embedded terminal. The caller builds `spec` from a shell-free argv; it
    /// is spawned directly under the PTY, never through a shell.
    ///
    /// # Errors
    /// `invalid_input` for a bad size, `conflict` when too many terminals are open,
    /// `ssh_unavailable`/`internal` when the PTY or child cannot start.
    pub fn open_command(
        &self,
        spec: &CommandSpec,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalOpened, SpiritError> {
        let cols = clamp_dim("cols", cols)?;
        let rows = clamp_dim("rows", rows)?;
        self.open_spec(spec, None, 0, TerminalMode::Interactive, cols, rows)
    }

    fn open_spec(
        &self,
        spec: &CommandSpec,
        slot_index: Option<u32>,
        window_index: u32,
        mode: TerminalMode,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalOpened, SpiritError> {
        if self.live_count() >= MAX_TERMINALS {
            return Err(SpiritError::new(
                SpiritErrorCode::Conflict,
                "too many open terminals; close one first",
            ));
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| internal("pty", error))?;
        let mut command = CommandBuilder::new(&spec.program);
        command.args(&spec.args);
        CommandBuilder::env(&mut command, "TERM", "xterm-256color");
        let CommandSpec { env: extra, .. } = &spec;
        for (key, value) in extra {
            CommandBuilder::env(&mut command, key, value);
        }
        let mut child = pair.slave.spawn_command(command).map_err(|error| {
            SpiritError::new(
                SpiritErrorCode::SshUnavailable,
                format!("terminal attach could not start: {error}"),
            )
        })?;
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| internal("reader", error))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| internal("writer", error))?;
        let terminal_id = ulid::Ulid::generate().to_string();
        let killer = child.clone_killer();
        lock(&self.terminals).insert(
            terminal_id.clone(),
            Entry {
                mode,
                writer,
                master: pair.master,
                killer,
            },
        );

        let (tx, rx) = sync_channel::<Chunk>(CHANNEL_DEPTH);
        std::thread::Builder::new()
            .name("terminal-reader".into())
            .spawn(move || read_loop(reader, &tx))
            .map_err(|error| internal("thread", error))?;

        let sink = Arc::clone(&self.sink);
        let terminals = Arc::clone(&self.terminals);
        let id = terminal_id.clone();
        std::thread::Builder::new()
            .name("terminal-emitter".into())
            .spawn(move || {
                let mut seq = 0u64;
                while let Ok(Chunk::Bytes(bytes)) = rx.recv() {
                    sink.emit(TerminalEvent::Data {
                        terminal_id: id.clone(),
                        seq,
                        data: STANDARD.encode(&bytes),
                    });
                    seq += 1;
                }
                let code = child
                    .wait()
                    .ok()
                    .and_then(|status| i32::try_from(status.exit_code()).ok());
                lock(&terminals).remove(&id);
                sink.emit(TerminalEvent::Exit {
                    terminal_id: id,
                    code,
                });
            })
            .map_err(|error| internal("thread", error))?;

        Ok(TerminalOpened {
            terminal_id,
            slot_index,
            window_index,
            mode,
        })
    }

    /// Sends input to an interactive terminal.
    ///
    /// # Errors
    /// `refused` for a read-only terminal (the bytes are dropped), `not_found` for an
    /// unknown or finished terminal, `invalid_input` for an oversized write.
    pub fn write(&self, terminal_id: &str, bytes: &[u8]) -> Result<(), SpiritError> {
        let mut terminals = lock(&self.terminals);
        let entry = terminals
            .get_mut(terminal_id)
            .ok_or_else(|| SpiritError::not_found("terminal"))?;
        if entry.mode == TerminalMode::ReadOnly {
            return Err(SpiritError::new(
                SpiritErrorCode::Refused,
                "this terminal is read-only",
            ));
        }
        if bytes.len() > MAX_WRITE_BYTES {
            return Err(SpiritError::invalid_input("bytes", "write is too large"));
        }
        entry
            .writer
            .write_all(bytes)
            .and_then(|()| entry.writer.flush())
            .map_err(|error| SpiritError::io("terminal write", &error))
    }

    /// Resizes the PTY; the kernel raises `SIGWINCH`, which ssh forwards to remote tmux.
    ///
    /// # Errors
    /// `invalid_input` for a bad size, `not_found` for an unknown terminal.
    pub fn resize(&self, terminal_id: &str, cols: u16, rows: u16) -> Result<(), SpiritError> {
        let cols = clamp_dim("cols", cols)?;
        let rows = clamp_dim("rows", rows)?;
        let terminals = lock(&self.terminals);
        let entry = terminals
            .get(terminal_id)
            .ok_or_else(|| SpiritError::not_found("terminal"))?;
        entry
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| internal("resize", error))
    }

    /// Kills the attach process and forgets the terminal. Idempotent.
    pub fn close(&self, terminal_id: &str) {
        let entry = lock(&self.terminals).remove(terminal_id);
        if let Some(mut entry) = entry {
            let _ = entry.killer.kill();
        }
    }

    /// Closes every live terminal (app shutdown).
    pub fn close_all(&self) {
        let all: Vec<Entry> = lock(&self.terminals)
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for mut entry in all {
            let _ = entry.killer.kill();
        }
    }
}

fn read_loop(mut reader: Box<dyn Read + Send>, tx: &SyncSender<Chunk>) {
    let mut buffer = vec![0u8; READ_CHUNK_BYTES];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                // A full channel blocks here: that is the back-pressure.
                if tx.send(Chunk::Bytes(buffer[..n].to_vec())).is_err() {
                    return;
                }
            }
        }
    }
    let _ = tx.send(Chunk::Eof);
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::*;

    fn manager() -> (TerminalManager, Receiver<TerminalEvent>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let manager = TerminalManager::new(move |event| {
            let _ = tx.lock().unwrap().send(event);
        });
        (manager, rx)
    }

    fn collect_until(rx: &Receiver<TerminalEvent>, needle: &str) -> bool {
        let mut text = String::new();
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(5)) {
            match event {
                TerminalEvent::Data { data, .. } => {
                    text.push_str(&String::from_utf8_lossy(&STANDARD.decode(data).unwrap()));
                    if text.contains(needle) {
                        return true;
                    }
                }
                TerminalEvent::Exit { .. } => {}
            }
        }
        false
    }

    fn sh(script: &str) -> CommandSpec {
        CommandSpec::new("/bin/sh", vec!["-c".into(), script.into()])
    }

    #[test]
    fn attach_spec_local_is_plain_argv() {
        let spec = attach_spec(&AttachTransport::Local, "ses_01", TerminalMode::ReadOnly).unwrap();
        assert_eq!(spec.program, "stackspirit");
        assert_eq!(spec.args, ["terminal", "attach", "ses_01", "--readonly"]);
        let spec =
            attach_spec(&AttachTransport::Local, "ses_01", TerminalMode::Interactive).unwrap();
        assert_eq!(spec.args.last().unwrap(), "--interactive");
    }

    #[test]
    fn attach_spec_remote_uses_ssh_tt_and_batch_mode() {
        let transport = AttachTransport::Remote {
            target: SshTarget::new("dev", "example.com", 22).unwrap(),
            options: SshOptions::new("/tmp/known_hosts"),
        };
        let spec = attach_spec(&transport, "ses_01", TerminalMode::ReadOnly).unwrap();
        assert_eq!(spec.program, "ssh");
        assert!(spec.args.contains(&"-tt".to_owned()));
        assert!(spec.args.contains(&"BatchMode=yes".to_owned()));
        assert!(
            spec.args
                .iter()
                .any(|a| a.starts_with("ServerAliveInterval="))
        );
        let last = spec.args.last().unwrap();
        assert!(
            last.contains("terminal") && last.contains("attach") && last.contains("--readonly")
        );
    }

    #[test]
    fn attach_spec_rejects_hostile_session_ids() {
        for bad in ["", "-x", "a b", "a;b", "$(x)", "a/b", "a\nb"] {
            assert!(
                attach_spec(&AttachTransport::Local, bad, TerminalMode::ReadOnly).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn parses_terminal_info_document() {
        let json = br#"{"session_id":"s1","node":"n","slot_index":3,"window_index":3,"mode":"watch","alive":true,"can_takeover":true,"can_resume":false,"attach_hint":"x"}"#;
        let info = parse_terminal_info(json).unwrap();
        assert_eq!(info.slot_index, Some(3));
        assert!(parse_terminal_info(b"nope").is_err());
    }

    #[test]
    fn streams_output_and_reports_exit() {
        let (manager, rx) = manager();
        let opened = manager
            .open_spec(
                &sh("printf hello-pty"),
                Some(2),
                2,
                TerminalMode::ReadOnly,
                80,
                24,
            )
            .unwrap();
        assert_eq!(opened.slot_index, Some(2));
        assert!(collect_until(&rx, "hello-pty"));
        let mut exited = false;
        while let Ok(event) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(event, TerminalEvent::Exit { code: Some(0), .. }) {
                exited = true;
                break;
            }
        }
        assert!(exited);
    }

    #[test]
    fn read_only_rejects_writes_and_interactive_forwards_them() {
        let (manager, rx) = manager();
        let ro = manager
            .open_spec(&sh("sleep 5"), None, 1, TerminalMode::ReadOnly, 80, 24)
            .unwrap();
        let err = manager.write(&ro.terminal_id, b"x").unwrap_err();
        assert_eq!(err.code, SpiritErrorCode::Refused);
        manager.close(&ro.terminal_id);

        let rw = manager
            .open_spec(&sh("cat"), None, 1, TerminalMode::Interactive, 80, 24)
            .unwrap();
        manager.write(&rw.terminal_id, b"ping-42\n").unwrap();
        assert!(collect_until(&rx, "ping-42"));
        manager.resize(&rw.terminal_id, 100, 30).unwrap();
        assert!(manager.resize(&rw.terminal_id, 0, 30).is_err());
        manager.close(&rw.terminal_id);
        assert_eq!(manager.live_count(), 0);
        assert_eq!(
            manager.write(&rw.terminal_id, b"x").unwrap_err().code,
            SpiritErrorCode::NotFound
        );
    }

    #[test]
    fn close_all_kills_children() {
        let (manager, _rx) = manager();
        for _ in 0..2 {
            manager
                .open_spec(&sh("sleep 30"), None, 1, TerminalMode::ReadOnly, 80, 24)
                .unwrap();
        }
        assert_eq!(manager.live_count(), 2);
        manager.close_all();
        assert_eq!(manager.live_count(), 0);
    }
}
