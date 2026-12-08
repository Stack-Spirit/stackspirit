//! Per-harness surface and Home (VPS) capability matrix.
//!
//! One structured record per harness answers: where can it run (`placement`), how does a
//! remote chat reach it (`remote_chat_mode`), what does StackSpirit's path to it support
//! (`supports`) and the exact one-step way to connect (`how_to_connect`). The matrix is
//! exposed by `stackspirit harness ls|info` and the `harness_capabilities` MCP tool.
//!
//! This file is deliberately self-contained (serde only): the CLI workspace carries a copy of
//! everything above the tests module at `runtime/crates/stackspirit-cli/src/cmd/harness_caps.rs`, because
//! the two Cargo workspaces cannot share a crate. Change both together; the id-parity tests
//! on each side fail when they drift.
//!
//! `supports` describes StackSpirit's own path to the harness, not the vendor product:
//! `image_attachments` is true only where StackSpirit's embedded chat can forward an image,
//! and `survives_laptop_sleep` is true only when the turn runs in a Home process that does
//! not depend on the laptop staying awake.

use serde::Serialize;

/// Where a harness can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// On the owner's own machine.
    Local,
    /// On the Home VPS.
    Home,
    /// Only as a local app that connects out to Home through MCP; it cannot run on Home.
    LocalSurfaceOnly,
}

/// How a remote chat with the harness is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteChatMode {
    /// The harness serves HTTP with a server-sent-event stream on Home (OpenCode).
    NativeHttpSse,
    /// A local desktop app that talks to Home only through StackSpirit's MCP server.
    McpSurfaceOnly,
    /// The harness runs on Home inside a tmux pseudo-terminal reached over SSH.
    SshPty,
}

/// What StackSpirit's path to the harness supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Supports {
    /// Output reaches the owner incrementally while the turn runs.
    pub streaming: bool,
    /// A running turn can be stopped from StackSpirit without killing the session.
    pub stop_mid_turn: bool,
    /// StackSpirit's chat can forward image attachments to the harness.
    pub image_attachments: bool,
    /// The turn keeps running when the owner's laptop sleeps or disconnects.
    pub survives_laptop_sleep: bool,
}

/// One harness's capability record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HarnessCapabilities {
    /// Stable harness id (a built-in manifest id, or `claude-desktop` / `cursor-desktop`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// `["local", "home"]` or `["local_surface_only"]`.
    pub placement: Vec<Placement>,
    /// How a remote chat reaches the harness.
    pub remote_chat_mode: RemoteChatMode,
    /// What StackSpirit's path to the harness supports.
    pub supports: Supports,
    /// The exact command, MCP setup or handoff instruction to connect it.
    pub how_to_connect: String,
}

/// Every id the matrix covers, in display order.
pub const CAPABILITY_IDS: [&str; 27] = [
    "opencode",
    "claude-code",
    "claude-desktop",
    "codex",
    "cursor-cli",
    "cursor-desktop",
    "gemini-cli",
    "antigravity",
    "aider",
    "goose",
    "github-copilot",
    "auggie",
    "kiro",
    "cline",
    "kilo",
    "qwen-code",
    "mistral-vibe",
    "kimi-code",
    "minimax-code",
    "glm-agent",
    "pi-acp",
    "devin-cli",
    "factory-droid",
    "grok-build",
    "junie",
    "crush",
    "amp",
];

const HOME_SUPPORTS: Supports = Supports {
    streaming: true,
    stop_mid_turn: true,
    image_attachments: false,
    survives_laptop_sleep: true,
};

const SURFACE_SUPPORTS: Supports = Supports {
    streaming: false,
    stop_mid_turn: false,
    image_attachments: false,
    survives_laptop_sleep: false,
};

/// `(id, name, binary, install, sign-in command or "")` for the Home terminal harnesses.
type CliRow = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const CLI_ROWS: [CliRow; 23] = [
    (
        "claude-code",
        "Claude Code",
        "claude",
        "npm install -g @anthropic-ai/claude-code",
        "claude auth login",
    ),
    (
        "codex",
        "Codex",
        "codex",
        "npm install -g @openai/codex",
        "codex login",
    ),
    (
        "cursor-cli",
        "Cursor CLI",
        "agent",
        "curl https://cursor.com/install -fsS | bash",
        "agent login",
    ),
    (
        "gemini-cli",
        "Gemini CLI",
        "gemini",
        "npm install -g @google/gemini-cli",
        "",
    ),
    (
        "aider",
        "Aider",
        "aider",
        "python -m pip install aider-install && aider-install",
        "",
    ),
    (
        "goose",
        "Goose",
        "goose",
        "curl -fsSL https://block.github.io/goose/install.sh | bash",
        "goose configure",
    ),
    (
        "github-copilot",
        "GitHub Copilot",
        "copilot",
        "npm install -g @github/copilot",
        "copilot login",
    ),
    (
        "auggie",
        "Auggie",
        "auggie",
        "npm install -g @augmentcode/auggie",
        "auggie login",
    ),
    (
        "kiro",
        "Kiro",
        "kiro-cli",
        "curl -fsSL https://cli.kiro.dev/install | bash",
        "kiro-cli login",
    ),
    ("cline", "Cline", "cline", "npm install -g cline", ""),
    (
        "kilo",
        "Kilo Code",
        "kilocode",
        "npm install -g @kilocode/cli",
        "",
    ),
    (
        "qwen-code",
        "Qwen Code",
        "qwen",
        "npm install -g @qwen-code/qwen-code",
        "",
    ),
    (
        "mistral-vibe",
        "Mistral Vibe",
        "vibe",
        "pip install mistral-vibe",
        "",
    ),
    ("kimi-code", "Kimi Code", "kimi", "pip install kimi-cli", ""),
    (
        "minimax-code",
        "MiniMax Code",
        "minimax",
        "npm install -g @minimax-ai/cli",
        "",
    ),
    (
        "glm-agent",
        "GLM Agent",
        "glm",
        "npm install -g glm-agent",
        "",
    ),
    ("pi-acp", "Pi ACP", "pi", "npm install -g pi-acp", ""),
    (
        "devin-cli",
        "Devin CLI",
        "devin",
        "npm install -g devin",
        "",
    ),
    (
        "factory-droid",
        "Factory Droid",
        "droid",
        "curl -fsSL https://app.factory.ai/cli | sh",
        "droid login",
    ),
    (
        "grok-build",
        "Grok Build",
        "grok",
        "npm install -g @xai/grok-cli",
        "",
    ),
    (
        "junie",
        "Junie",
        "junie",
        "npm install -g @jetbrains/junie",
        "",
    ),
    (
        "crush",
        "Crush",
        "crush",
        "go install github.com/charmbracelet/crush@latest",
        "",
    ),
    ("amp", "Amp", "amp", "npm install -g @sourcegraph/amp", ""),
];

/// The MCP handoff client name for a harness, when it has a local MCP surface form.
fn handoff_client(id: &str) -> Option<&'static str> {
    match id {
        "claude-code" => Some("claude-code"),
        "cursor-cli" => Some("cursor"),
        _ => None,
    }
}

fn cli_record(row: &CliRow) -> HarnessCapabilities {
    let (id, name, binary, install, auth) = *row;
    let sign_in = if auth.is_empty() {
        format!("sign in inside `{binary}` on first run")
    } else {
        format!("sign in with `{auth}`")
    };
    let mut how = format!(
        "On Home: install with `{install}`, {sign_in}, then run `stackspirit terminal attach <session-id>` \
         to attach to its tmux window (it keeps running if you disconnect)."
    );
    if let Some(client) = handoff_client(id) {
        how.push_str(&format!(
            " To use it as a local MCP surface instead: `stackspirit surface handoff-config --client {client}`."
        ));
    }
    HarnessCapabilities {
        id: id.to_owned(),
        name: name.to_owned(),
        placement: vec![Placement::Local, Placement::Home],
        remote_chat_mode: RemoteChatMode::SshPty,
        supports: HOME_SUPPORTS,
        how_to_connect: how,
    }
}

fn surface_record(id: &str, name: &str, client: &str, config_file: &str) -> HarnessCapabilities {
    HarnessCapabilities {
        id: id.to_owned(),
        name: name.to_owned(),
        placement: vec![Placement::LocalSurfaceOnly],
        remote_chat_mode: RemoteChatMode::McpSurfaceOnly,
        supports: SURFACE_SUPPORTS,
        how_to_connect: format!(
            "Local app only (cannot run on Home): pair it with `stackspirit surface pair`, run \
             `stackspirit surface handoff-config --client {client}` and paste the printed snippet into \
             `{config_file}`, then send the printed trigger prompt so it takes over the session through MCP."
        ),
    }
}

/// Returns the capability record of every covered harness, in display order.
#[must_use]
pub fn harness_capability_matrix() -> Vec<HarnessCapabilities> {
    let opencode = HarnessCapabilities {
        id: "opencode".to_owned(),
        name: "OpenCode".to_owned(),
        placement: vec![Placement::Local, Placement::Home],
        remote_chat_mode: RemoteChatMode::NativeHttpSse,
        supports: Supports {
            streaming: true,
            stop_mid_turn: true,
            image_attachments: true,
            survives_laptop_sleep: true,
        },
        how_to_connect:
            "Built in, no setup: run `stackspirit chat <session-id>` (or open the session in \
                         StackSpirit Desktop). OpenCode serves HTTP with an SSE stream on Home."
                .to_owned(),
    };
    let claude_desktop = surface_record(
        "claude-desktop",
        "Claude Desktop",
        "claude-desktop",
        "~/Library/Application Support/Claude/claude_desktop_config.json",
    );
    let cursor_desktop = surface_record(
        "cursor-desktop",
        "Cursor Desktop",
        "cursor",
        "~/.cursor/mcp.json",
    );
    let antigravity = surface_record(
        "antigravity",
        "Antigravity Desktop",
        "antigravity",
        "~/.gemini/config/mcp_config.json",
    );
    let mut records: Vec<HarnessCapabilities> = Vec::with_capacity(CAPABILITY_IDS.len());
    for id in CAPABILITY_IDS {
        let record = match id {
            "opencode" => opencode.clone(),
            "claude-desktop" => claude_desktop.clone(),
            "cursor-desktop" => cursor_desktop.clone(),
            "antigravity" => antigravity.clone(),
            other => match CLI_ROWS.iter().find(|row| row.0 == other) {
                Some(row) => cli_record(row),
                None => continue,
            },
        };
        records.push(record);
    }
    records
}

/// Looks one harness up by id.
#[must_use]
pub fn harness_capability(id: &str) -> Option<HarnessCapabilities> {
    harness_capability_matrix()
        .into_iter()
        .find(|record| record.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::BUILTIN_HARNESS_IDS;

    #[test]
    fn matrix_covers_every_builtin_harness_and_the_desktop_surfaces() {
        let matrix = harness_capability_matrix();
        assert_eq!(matrix.len(), CAPABILITY_IDS.len());
        for id in BUILTIN_HARNESS_IDS {
            assert!(
                matrix.iter().any(|r| r.id == id),
                "builtin {id} missing from the matrix"
            );
        }
        for id in ["claude-desktop", "cursor-desktop"] {
            assert!(matrix.iter().any(|r| r.id == id), "{id} missing");
        }
        let mut ids: Vec<&str> = matrix.iter().map(|r| r.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), matrix.len(), "duplicate ids");
    }

    #[test]
    fn placement_and_mode_are_consistent() {
        for record in harness_capability_matrix() {
            let surface_only = record.placement == [Placement::LocalSurfaceOnly];
            assert_eq!(
                surface_only,
                record.remote_chat_mode == RemoteChatMode::McpSurfaceOnly,
                "{}",
                record.id
            );
            if !surface_only {
                assert_eq!(
                    record.placement,
                    [Placement::Local, Placement::Home],
                    "{}",
                    record.id
                );
            }
            if surface_only {
                assert!(!record.supports.survives_laptop_sleep, "{}", record.id);
            }
            assert!(!record.how_to_connect.is_empty(), "{}", record.id);
            assert!(!record.how_to_connect.contains("TODO"), "{}", record.id);
        }
    }

    #[test]
    fn named_harnesses_have_the_documented_mode() {
        let mode = |id: &str| harness_capability(id).expect(id).remote_chat_mode;
        assert_eq!(mode("opencode"), RemoteChatMode::NativeHttpSse);
        for id in ["antigravity", "claude-desktop", "cursor-desktop"] {
            assert_eq!(mode(id), RemoteChatMode::McpSurfaceOnly, "{id}");
        }
        for id in [
            "claude-code",
            "codex",
            "cursor-cli",
            "gemini-cli",
            "aider",
            "goose",
        ] {
            assert_eq!(mode(id), RemoteChatMode::SshPty, "{id}");
        }
        let opencode = harness_capability("opencode").unwrap();
        assert!(opencode.supports.image_attachments && opencode.supports.survives_laptop_sleep);
        assert!(harness_capability("nope").is_none());
    }

    #[test]
    fn wire_shape_is_snake_case() {
        let value = serde_json::to_value(harness_capability("antigravity").unwrap()).unwrap();
        assert_eq!(
            value["placement"],
            serde_json::json!(["local_surface_only"])
        );
        assert_eq!(value["remote_chat_mode"], "mcp_surface_only");
        assert_eq!(value["supports"]["stop_mid_turn"], false);
        let value = serde_json::to_value(harness_capability("opencode").unwrap()).unwrap();
        assert_eq!(value["remote_chat_mode"], "native_http_sse");
        assert_eq!(value["placement"], serde_json::json!(["local", "home"]));
    }
}
