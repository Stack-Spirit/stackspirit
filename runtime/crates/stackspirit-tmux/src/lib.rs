//! Safe tmux window management for StackSpirit job sessions.
//!
//! tmux windows are views: they run a read-only log follower, never a harness
//! TUI and never a control channel. Every session this crate touches must be
//! in the `stackspirit-` namespace; foreign windows are never killed. There is no
//! keystroke capability by design; respawns are limited to the in-place slot
//! recycle in `slots` and the tagged fixed-window respawn used by `up --replace`.
//!
//! Spec: `docs/design/crates/stackspirit-tmux.md`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
pub mod fake;
mod manager;
pub mod orchestrator_windows;
pub mod quote;
pub mod slots;
mod tmux;

pub use error::TmuxError;
pub use manager::{
    FIXED_WINDOWS, LayoutSpec, ManagedScope, WindowInfo, WindowManager, WindowSpec, session_name_for_project,
    window_name_for_job,
};
pub use slots::{MANAGED_SESSION, MANAGED_TAG, ManagedWindowState, SlotWindow};
pub use tmux::{Tmux, socket_name_for_home};
