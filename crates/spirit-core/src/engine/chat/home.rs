//! The Home chat transport seam.
//!
//! A `location: "home"` orchestrator listens on Home's loopback (the VPS). The unified
//! `HomeTransport` bridge (`stackspirit-agent`, ss-341) exposes that loopback port on an
//! ephemeral `127.0.0.1` port on this machine behind a bridge token. This module is the
//! `spirit-core` side: it never dials Home itself, it asks an injected [`HomeBridgeAttach`]
//! for the local port and token, then lets the existing loopback HTTP/SSE transport run
//! unchanged over it (streaming, `/abort`, permission replies and multipart images).
//!
//! Invariants: the local port, bridge token, Home port, auth and native session id never leave
//! `spirit-core`; an unreachable Home is a typed `chat_home_unreachable` gate and the caller
//! never falls back to the bundled engine; the Home port is only ever dialed through
//! the bridge.

use std::fmt;
use std::sync::Arc;

use zeroize::Zeroizing;

use crate::error::{SpiritError, SpiritErrorCode};

/// Header the loopback bridge authenticates a client with. Mirrors
/// `stackspirit_protocol::HOME_BRIDGE_TOKEN_HEADER`.
pub const HOME_BRIDGE_TOKEN_HEADER: &str = "x-stackspirit-bridge-token";

/// A live attachment to the loopback bridge for one Home opencode port.
///
/// It carries a secret token, so `Debug` redacts everything.
#[derive(Clone)]
pub struct HomeBridgeEndpoint {
    /// The bridge's ephemeral `127.0.0.1` port on this machine.
    pub local_port: u16,
    /// The bridge token; sent only in [`HOME_BRIDGE_TOKEN_HEADER`].
    pub token: Zeroizing<String>,
}

impl fmt::Debug for HomeBridgeEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeBridgeEndpoint")
            .field("local_port", &"[redacted]")
            .field("token", &"[redacted]")
            .finish()
    }
}

/// Why the bridge could not be attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeBridgeError {
    /// No Home connection is saved or paired, so there is nothing to bridge.
    NotConnected,
    /// Home did not answer (offline, asleep, network down).
    Unreachable,
    /// The bridge refused the request (non-loopback or bad token).
    Refused,
}

/// Attaches (or re-attaches) the loopback bridge for one Home opencode port.
///
/// Implemented in the desktop host over `stackspirit_agent::HomeTransport`. Calling it again
/// after sleep/wake or a reconnect is the re-attach step: an existing healthy bridge is
/// returned, a stale one is redialed. It must not touch Home's `opencode serve`.
pub trait HomeBridgeAttach: Send + Sync {
    /// Returns the local port and token for `remote_port` on Home's loopback.
    fn attach(&self, remote_port: u16) -> Result<HomeBridgeEndpoint, HomeBridgeError>;
}

/// The shared bridge handle a provider holds.
pub type SharedHomeBridge = Arc<dyn HomeBridgeAttach>;

/// The typed gate for a Home that cannot be reached. Never degrades to the local engine.
pub(crate) fn home_unreachable(name: &str, reason: HomeBridgeError) -> SpiritError {
    let detail = match reason {
        HomeBridgeError::NotConnected => "has no connected Home to bridge to",
        HomeBridgeError::Unreachable => "could not be reached through the Home connection",
        HomeBridgeError::Refused => "was refused by the local Home bridge",
    };
    SpiritError::new(
        SpiritErrorCode::Gate,
        format!(
            "chat_home_unreachable: the {} orchestrator {detail}",
            crate::engine::chat::endpoint::safe_detail(name, "requested")
        ),
    )
    .with_hint(
        "Check that this Mac can reach your Home server, then retry. The chat never falls back to the local engine.",
    )
}
