//! Wire vocabulary of the unified Home transport bridge.
//!
//! One saved Home connection (StackSpirit Relay or SSH) is bridged to an ephemeral loopback
//! listener on the client machine. These types describe the bridge to Desktop, CLI and MCP; they
//! never carry the bridge token.

use serde::{Deserialize, Serialize};

/// Header a local client sends to authenticate to the loopback bridge.
pub const HOME_BRIDGE_TOKEN_HEADER: &str = "x-stackspirit-bridge-token";

/// Which saved Home connection carries the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeTransportKind {
    /// Paired through StackSpirit Relay: no inbound VPS port and no SSH key.
    Relay,
    /// The saved SSH connection, multiplexed over one control master.
    Ssh,
}

/// Connection health of a bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeBridgeHealth {
    /// The last dial to Home succeeded.
    Connected,
    /// The last dial failed; the next client connection redials.
    Reconnecting,
    /// The bridge was shut down.
    Closed,
}

/// What a client needs to reach Home's opencode through the bridge. Contains no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeBridgeInfo {
    /// The transport carrying the bridge.
    pub transport: HomeTransportKind,
    /// Client-side loopback address, always `127.0.0.1:<ephemeral>`.
    pub local_addr: String,
    /// The opencode port on Home's loopback.
    pub remote_port: u16,
}

/// Returns true when `host` is a literal loopback address (never a name or wildcard).
pub fn is_loopback_literal(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
