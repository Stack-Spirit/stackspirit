//! Repository methods for the `session_terminals` table.
//!
//! One row per session that owns a managed tmux window on the private StackSpirit tmux
//! server. The row records where the window is (socket, `TMUX_TMPDIR`, session, immutable
//! window id and index) so `stackspirit terminal info|attach` can resolve it without asking
//! tmux first. No secrets are stored.

use rusqlite::{OptionalExtension, params};
use stackspirit_protocol::{SessionId, Timestamp};

use crate::convert::{corrupt, ts_from_text, ts_to_text};
use crate::db::Store;
use crate::error::StoreError;

/// How a terminal window is meant to be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalMode {
    /// A read-only follower of an automated worker.
    Watch,
    /// A human-takeover window.
    Interactive,
}

impl TerminalMode {
    /// The stored text value.
    pub fn as_str(self) -> &'static str {
        match self {
            TerminalMode::Watch => "watch",
            TerminalMode::Interactive => "interactive",
        }
    }

    fn parse(text: &str) -> Result<Self, StoreError> {
        match text {
            "watch" => Ok(TerminalMode::Watch),
            "interactive" => Ok(TerminalMode::Interactive),
            other => Err(corrupt("session_terminals.mode", other)),
        }
    }
}

/// One `session_terminals` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTerminal {
    /// Owning session.
    pub session_id: SessionId,
    /// Run that currently occupies the window, when any.
    pub run_id: Option<String>,
    /// Node that hosts the tmux server.
    pub node: String,
    /// Fixed worker slot `1..N`; `None` for an overflow window.
    pub slot_index: Option<u32>,
    /// `tmux -L` socket name.
    pub tmux_socket: String,
    /// Private `TMUX_TMPDIR`.
    pub tmux_tmpdir: String,
    /// tmux session name.
    pub tmux_session: String,
    /// Immutable tmux window id such as `@4`.
    pub tmux_window_id: String,
    /// Numeric tmux window index.
    pub window_index: u32,
    /// Window mode.
    pub mode: TerminalMode,
    /// Last write time.
    pub updated_at: Timestamp,
}

const COLUMNS: &str = "session_id, run_id, node, slot_index, tmux_socket, tmux_tmpdir, tmux_session, \
                       tmux_window_id, window_index, mode, updated_at";

type Raw = (
    String,
    Option<String>,
    String,
    Option<i64>,
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
);

fn read_raw(row: &rusqlite::Row<'_>) -> rusqlite::Result<Raw> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
    ))
}

fn convert(raw: Raw) -> Result<SessionTerminal, StoreError> {
    let session_id = SessionId::parse(&raw.0).map_err(|err| corrupt("session_terminals.session_id", err))?;
    let slot_index = raw
        .3
        .map(|slot| u32::try_from(slot).map_err(|err| corrupt("session_terminals.slot_index", err)))
        .transpose()?;
    let window_index = u32::try_from(raw.8).map_err(|err| corrupt("session_terminals.window_index", err))?;
    Ok(SessionTerminal {
        session_id,
        run_id: raw.1,
        node: raw.2,
        slot_index,
        tmux_socket: raw.4,
        tmux_tmpdir: raw.5,
        tmux_session: raw.6,
        tmux_window_id: raw.7,
        window_index,
        mode: TerminalMode::parse(&raw.9)?,
        updated_at: ts_from_text(&raw.10, "session_terminals.updated_at")?,
    })
}

impl Store {
    /// Inserts or replaces the terminal target of a session.
    pub fn upsert_session_terminal(&self, terminal: &SessionTerminal) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO main.session_terminals (
               session_id, run_id, node, slot_index, tmux_socket, tmux_tmpdir, tmux_session,
               tmux_window_id, window_index, mode, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(session_id) DO UPDATE SET
               run_id = excluded.run_id,
               node = excluded.node,
               slot_index = excluded.slot_index,
               tmux_socket = excluded.tmux_socket,
               tmux_tmpdir = excluded.tmux_tmpdir,
               tmux_session = excluded.tmux_session,
               tmux_window_id = excluded.tmux_window_id,
               window_index = excluded.window_index,
               mode = excluded.mode,
               updated_at = excluded.updated_at",
            params![
                terminal.session_id.as_str(),
                terminal.run_id,
                terminal.node,
                terminal.slot_index.map(i64::from),
                terminal.tmux_socket,
                terminal.tmux_tmpdir,
                terminal.tmux_session,
                terminal.tmux_window_id,
                i64::from(terminal.window_index),
                terminal.mode.as_str(),
                ts_to_text(terminal.updated_at),
            ],
        )?;
        Ok(())
    }

    /// Returns the terminal target of a session, when it has one.
    pub fn session_terminal(&self, session: &SessionId) -> Result<Option<SessionTerminal>, StoreError> {
        let raw = self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM main.session_terminals WHERE session_id = ?1"),
                [session.as_str()],
                read_raw,
            )
            .optional()?;
        raw.map(convert).transpose()
    }

    /// Returns the terminal target that currently owns `slot_index` on `node`.
    pub fn session_terminal_for_slot(
        &self,
        node: &str,
        slot_index: u32,
    ) -> Result<Option<SessionTerminal>, StoreError> {
        let raw = self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM main.session_terminals
                     WHERE node = ?1 AND slot_index = ?2 ORDER BY updated_at DESC LIMIT 1"
                ),
                params![node, i64::from(slot_index)],
                read_raw,
            )
            .optional()?;
        raw.map(convert).transpose()
    }

    /// Lists every terminal target, newest first.
    pub fn list_session_terminals(&self) -> Result<Vec<SessionTerminal>, StoreError> {
        let mut statement = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM main.session_terminals ORDER BY updated_at DESC, session_id"
        ))?;
        let rows = statement.query_map([], read_raw)?;
        let mut out = Vec::new();
        for raw in rows {
            out.push(convert(raw?)?);
        }
        Ok(out)
    }

    /// Detaches `run_id` from a terminal after the run ended, leaving the window pointer.
    ///
    /// The row stays so the final screen can still be attached until the slot is reused.
    pub fn clear_session_terminal_run(&self, session: &SessionId, now: Timestamp) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE main.session_terminals SET run_id = NULL, updated_at = ?2 WHERE session_id = ?1",
            params![session.as_str(), ts_to_text(now)],
        )?;
        Ok(changed > 0)
    }

    /// Deletes the terminal target of a session; returns whether a row existed.
    pub fn delete_session_terminal(&self, session: &SessionId) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "DELETE FROM main.session_terminals WHERE session_id = ?1",
            [session.as_str()],
        )?;
        Ok(changed > 0)
    }

    /// Deletes every terminal row that points at `slot_index` on `node` except `keep`.
    ///
    /// A slot window is reused in place, so rows of earlier sessions would point at a window
    /// that now shows another job.
    pub fn delete_stale_slot_terminals(
        &self,
        node: &str,
        slot_index: u32,
        keep: &SessionId,
    ) -> Result<u64, StoreError> {
        let changed = self.conn.execute(
            "DELETE FROM main.session_terminals WHERE node = ?1 AND slot_index = ?2 AND session_id <> ?3",
            params![node, i64::from(slot_index), keep.as_str()],
        )?;
        Ok(changed as u64)
    }
}
