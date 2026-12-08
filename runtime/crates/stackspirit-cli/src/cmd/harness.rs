//! `stackspirit harness ls|info` — the per-harness surface and Home capability matrix.
//!
//! The data lives in [`super::harness_caps`] (a copy of spirit-core's
//! `harnesses::capabilities`); this module only renders it for the CLI and the
//! `harness_capabilities` MCP tool. Nothing here reads a credential or touches the network.

use clap::{Args, Subcommand};
use serde_json::{Value, json};

use super::harness_caps::{
    HarnessCapabilities, Placement, RemoteChatMode, harness_capability, harness_capability_matrix,
};
use crate::output::{Table, print_json};
use crate::{CliError, Ctx, IoStreams};

/// Arguments for `stackspirit harness`.
#[derive(Debug, Clone, Args)]
pub struct HarnessArgs {
    /// The harness subcommand.
    #[command(subcommand)]
    pub command: HarnessCommand,
}

/// `stackspirit harness` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum HarnessCommand {
    /// List every harness with its placement, remote chat mode and supported features.
    Ls,
    /// Show one harness's capabilities and the exact steps to connect it.
    Info(HarnessInfoArgs),
}

/// Arguments for `stackspirit harness info`.
#[derive(Debug, Clone, Args)]
pub struct HarnessInfoArgs {
    /// Harness id, for example `opencode`, `antigravity` or `claude-code`.
    pub id: String,
}

/// The capability list as the JSON document shared by the CLI and MCP.
pub(crate) fn matrix_json() -> Value {
    json!({ "harnesses": harness_capability_matrix() })
}

/// Looks one harness up for the CLI and MCP, with the known ids in the error.
pub(crate) fn info_json(id: &str) -> Result<Value, CliError> {
    let id = id.trim().to_ascii_lowercase();
    match harness_capability(&id) {
        Some(record) => serde_json::to_value(record).map_err(|error| CliError::Invalid(error.to_string())),
        None => {
            let known: Vec<String> = harness_capability_matrix().into_iter().map(|r| r.id).collect();
            Err(CliError::NotFound(format!(
                "harness {id:?}; known ids: {}",
                known.join(", ")
            )))
        }
    }
}

fn placement_text(record: &HarnessCapabilities) -> String {
    record
        .placement
        .iter()
        .map(|p| match p {
            Placement::Local => "local",
            Placement::Home => "home",
            Placement::LocalSurfaceOnly => "local_surface_only",
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn mode_text(mode: RemoteChatMode) -> &'static str {
    match mode {
        RemoteChatMode::NativeHttpSse => "native_http_sse",
        RemoteChatMode::McpSurfaceOnly => "mcp_surface_only",
        RemoteChatMode::SshPty => "ssh_pty",
    }
}

fn yes_no(value: bool) -> String {
    if value { "yes" } else { "no" }.to_owned()
}

/// Runs `stackspirit harness`.
pub fn run(ctx: &Ctx, io: &mut dyn IoStreams, args: &HarnessArgs) -> Result<i32, CliError> {
    match &args.command {
        HarnessCommand::Ls => {
            if ctx.json() {
                print_json(io, &matrix_json())?;
                return Ok(0);
            }
            let mut table = Table::new(&["ID", "PLACEMENT", "CHAT", "STREAM", "STOP", "IMAGES", "SLEEP-SAFE"]);
            for record in harness_capability_matrix() {
                table.row(vec![
                    record.id.clone(),
                    placement_text(&record),
                    mode_text(record.remote_chat_mode).to_owned(),
                    yes_no(record.supports.streaming),
                    yes_no(record.supports.stop_mid_turn),
                    yes_no(record.supports.image_attachments),
                    yes_no(record.supports.survives_laptop_sleep),
                ]);
            }
            write!(io.out(), "{}", table.render(ctx.color()))?;
        }
        HarnessCommand::Info(info) => {
            let value = info_json(&info.id)?;
            if ctx.json() {
                print_json(io, &value)?;
                return Ok(0);
            }
            let record = harness_capability(&info.id.trim().to_ascii_lowercase())
                .ok_or_else(|| CliError::NotFound(format!("harness {:?}", info.id)))?;
            let out = io.out();
            writeln!(out, "{} ({})", record.name, record.id)?;
            writeln!(out, "placement:        {}", placement_text(&record))?;
            writeln!(out, "remote chat mode: {}", mode_text(record.remote_chat_mode))?;
            writeln!(out, "streaming:        {}", yes_no(record.supports.streaming))?;
            writeln!(out, "stop mid-turn:    {}", yes_no(record.supports.stop_mid_turn))?;
            writeln!(out, "image attachments: {}", yes_no(record.supports.image_attachments))?;
            writeln!(
                out,
                "survives sleep:   {}",
                yes_no(record.supports.survives_laptop_sleep)
            )?;
            writeln!(out, "how to connect:   {}", record.how_to_connect)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The built-in manifest ids spirit-core ships; spirit-core's own test pins its side.
    const BUILTIN_IDS: [&str; 25] = [
        "opencode",
        "cursor-cli",
        "github-copilot",
        "auggie",
        "kiro",
        "goose",
        "codex",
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
        "claude-code",
        "gemini-cli",
        "antigravity",
        "aider",
        "crush",
        "amp",
    ];

    #[test]
    fn matrix_covers_every_builtin_harness_and_the_desktop_surfaces() {
        let matrix = harness_capability_matrix();
        for id in BUILTIN_IDS.iter().chain(["claude-desktop", "cursor-desktop"].iter()) {
            assert!(matrix.iter().any(|r| r.id == *id), "{id} missing");
        }
        assert_eq!(matrix.len(), BUILTIN_IDS.len() + 2);
    }

    #[test]
    fn named_harnesses_have_the_documented_shape() {
        let opencode = info_json("opencode").unwrap();
        assert_eq!(opencode["remote_chat_mode"], "native_http_sse");
        assert_eq!(opencode["placement"], json!(["local", "home"]));
        assert_eq!(opencode["supports"]["image_attachments"], true);
        let agy = info_json("Antigravity").unwrap();
        assert_eq!(agy["remote_chat_mode"], "mcp_surface_only");
        assert_eq!(agy["placement"], json!(["local_surface_only"]));
        assert!(
            agy["how_to_connect"]
                .as_str()
                .unwrap()
                .contains("handoff-config --client antigravity")
        );
        for id in ["claude-code", "codex", "cursor-cli", "gemini-cli", "aider", "goose"] {
            let value = info_json(id).unwrap();
            assert_eq!(value["remote_chat_mode"], "ssh_pty", "{id}");
            assert_eq!(value["supports"]["survives_laptop_sleep"], true, "{id}");
        }
        assert!(matches!(info_json("nope"), Err(CliError::NotFound(_))));
    }
}
