//! Read-only terminal viewer for stock CLI sessions (Claude Code, Gemini CLI, Codex CLI...).
//!
//! The Always-On Machine runs each worker CLI inside a tmux pane. This module reads that
//! pane with `tmux capture-pane -p -e -J` over the existing SSH transport and returns the
//! text for a monospace terminal pane. Rules:
//!
//! - **Read only.** Nothing is ever sent to the pane (no `send-keys`), so a stock consumer
//!   CLI is shown exactly as it renders, never rewritten into chat bubbles.
//! - **Argv only.** The tmux target is validated and passed as one quoted argv element.
//! - **Sanitized.** Only SGR colour sequences survive; OSC, cursor-movement, device and
//!   private-mode sequences and every C0/C1 control except `\n` and `\t` are removed.
//! - **Bounded.** The scrollback requested, bytes read and lines returned are all capped.
//! - **No secrets read.** No file or environment variable is read; only the pane text.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{SpiritError, SpiritErrorCode};
use crate::ssh::SshRemote;

/// Most scrollback lines requested from tmux.
pub const MAX_SCROLLBACK_LINES: u32 = 2000;
/// Default scrollback lines.
pub const DEFAULT_SCROLLBACK_LINES: u32 = 500;
/// Most bytes read from one capture.
pub const CAPTURE_MAX_BYTES: usize = 512 * 1024;
/// Most characters returned to the renderer.
pub const VIEW_MAX_CHARS: usize = 256 * 1024;
/// Longest accepted session id or tmux target.
const MAX_TARGET_LEN: usize = 128;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// One sanitized capture of a live terminal pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSnapshot {
    /// Sanitized text; SGR colour sequences only.
    pub text: String,
    /// Number of lines in `text`.
    pub lines: u32,
    /// True when the head of the capture was dropped to fit the bounds.
    pub truncated: bool,
}

/// Validates a session id or tmux session name.
///
/// # Errors
/// `invalid_input` for an empty, long or non `[A-Za-z0-9_.-]` value.
pub fn validate_target(target: &str) -> Result<(), SpiritError> {
    let ok = !target.is_empty()
        && target.len() <= MAX_TARGET_LEN
        && !target.starts_with('-')
        && target
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if ok {
        Ok(())
    } else {
        Err(SpiritError::new(
            SpiritErrorCode::InvalidInput,
            "terminal session: use letters, digits, `_`, `.` and `-` only",
        ))
    }
}

/// Removes everything but printable text, `\n`, `\t` and SGR (`ESC [ ... m`) sequences.
#[must_use]
pub fn sanitize_terminal(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\u{1b}' => {
                i += 1;
                match chars.get(i) {
                    Some('[') => {
                        let start = i + 1;
                        let mut j = start;
                        while j < chars.len() && ('\u{20}'..='\u{3f}').contains(&chars[j]) {
                            j += 1;
                        }
                        let final_byte = chars.get(j).copied();
                        let params: String = chars[start..j.min(chars.len())].iter().collect();
                        if final_byte == Some('m')
                            && params
                                .chars()
                                .all(|p| p.is_ascii_digit() || p == ';' || p == ':')
                            && params.len() <= 64
                        {
                            out.push('\u{1b}');
                            out.push('[');
                            out.push_str(&params);
                            out.push('m');
                        }
                        i = j + 1;
                    }
                    Some(']' | 'P' | '_' | '^' | 'X') => {
                        // OSC / DCS / APC / PM / SOS: skip to BEL or ST.
                        i += 1;
                        while i < chars.len() {
                            if chars[i] == '\u{7}' {
                                i += 1;
                                break;
                            }
                            if chars[i] == '\u{1b}' && chars.get(i + 1) == Some(&'\\') {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    Some(_) => i += 1, // two-byte escape such as ESC c or ESC 7
                    None => {}
                }
            }
            '\n' | '\t' => {
                out.push(c);
                i += 1;
            }
            '\r' => {
                // Normalise CRLF; a lone CR is dropped.
                i += 1;
            }
            c if c.is_control() => i += 1,
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Keeps the tail of `text` within `max_chars`, cutting at a line start.
fn bound_tail(text: String, max_chars: usize) -> (String, bool) {
    let count = text.chars().count();
    if count <= max_chars {
        return (text, false);
    }
    let skip = count - max_chars;
    let byte = text.char_indices().nth(skip).map_or(text.len(), |(b, _)| b);
    let tail = &text[byte..];
    let tail = tail.find('\n').map_or(tail, |n| &tail[n + 1..]);
    (tail.to_owned(), true)
}

/// Reads live tmux panes through an SSH remote.
#[derive(Debug, Clone)]
pub struct TerminalViewer {
    remote: SshRemote,
}

impl TerminalViewer {
    /// Builds a viewer over an existing remote.
    #[must_use]
    pub fn new(remote: SshRemote) -> Self {
        Self { remote }
    }

    /// Captures the visible pane plus `scrollback` lines of history for one session.
    ///
    /// Tries the StackSpirit-named tmux session `stackspirit-<id>` first, then the bare id.
    ///
    /// # Errors
    /// `invalid_input` for a bad id, `not_found` when no pane exists, or an SSH error.
    pub async fn read(
        &self,
        session_id: &str,
        scrollback: Option<u32>,
    ) -> Result<TerminalSnapshot, SpiritError> {
        validate_target(session_id)?;
        let lines = scrollback
            .unwrap_or(DEFAULT_SCROLLBACK_LINES)
            .min(MAX_SCROLLBACK_LINES);
        let candidates = [format!("stackspirit-{session_id}"), session_id.to_owned()];
        for name in candidates {
            let argv = capture_argv(&name, lines);
            let output = self
                .remote
                .run_with_cap(&argv, CAPTURE_TIMEOUT, CAPTURE_MAX_BYTES)
                .await?;
            if !output.success() {
                continue;
            }
            let raw = String::from_utf8_lossy(&output.stdout);
            let clean = sanitize_terminal(&raw);
            let clean = clean.trim_end_matches('\n').to_owned();
            let (text, truncated) = bound_tail(clean, VIEW_MAX_CHARS);
            let line_count = u32::try_from(text.lines().count()).unwrap_or(u32::MAX);
            return Ok(TerminalSnapshot {
                text,
                lines: line_count,
                truncated,
            });
        }
        Err(SpiritError::not_found("terminal for this session")
            .with_hint("The session has no live tmux pane on the server; it may have finished."))
    }
}

fn capture_argv(name: &str, lines: u32) -> Vec<String> {
    vec![
        "tmux".to_owned(),
        "capture-pane".to_owned(),
        "-p".to_owned(),
        "-e".to_owned(),
        "-J".to_owned(),
        "-t".to_owned(),
        format!("={name}:"),
        "-S".to_owned(),
        format!("-{lines}"),
    ]
}
