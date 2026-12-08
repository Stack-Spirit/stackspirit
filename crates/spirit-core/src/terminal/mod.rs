//! Terminal support for stock CLI sessions.
//!
//! - [`viewer`]: the legacy sanitized `tmux capture-pane` snapshot (still used as the
//!   transcript fallback and by the CLI).
//! - [`pty`]: the real [`TerminalManager`], which attaches to the managed tmux window of a
//!   session through `stackspirit terminal attach` inside a `portable-pty` and streams raw
//!   bytes to the renderer.

pub mod handoff;
pub mod pty;
pub mod viewer;

pub use handoff::{HandoffAction, HandoffResult, handoff_argv, handoff_local_spec, parse_handoff};
pub use pty::{
    AttachTransport, TerminalEvent, TerminalManager, TerminalMode, TerminalOpened,
    TerminalSessionInfo, TerminalSink, attach_spec, parse_terminal_info,
};
pub use viewer::{
    CAPTURE_MAX_BYTES, DEFAULT_SCROLLBACK_LINES, MAX_SCROLLBACK_LINES, TerminalSnapshot,
    TerminalViewer, VIEW_MAX_CHARS, sanitize_terminal, validate_target,
};
