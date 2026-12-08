//! `stackspirit plugin` — install the bundled client plugin into its own directory.
//!
//! Decision (`docs/MCP-APP-UI.md`): the installer writes only `plugin.json`, `README.md`, a
//! rendered `mcp_config.snippet.json` and the `icon.svg`/`icon.png` the manifest names into a plugin directory. It never edits a client's own
//! config (`~/.gemini/config/mcp_config.json`); the user merges the printed entry. The bundle
//! is embedded here so a release binary works without a checkout; `plugins/antigravity/` is the
//! reviewable mirror and a unit test keeps the two identical. Runs locally with no home
//! database, and nothing written holds a token or secret.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::cli::{PluginCommand, PluginInstallArgs};
use crate::cmd::surface::build_handoff_config;
use crate::{CliError, IoStreams};

/// Plugins this binary can install.
const PLUGINS: &[&str] = &["antigravity"];

const MANIFEST: &str = r#"{
  "name": "stackspirit",
  "displayName": "StackSpirit",
  "description": "Read-only StackSpirit fleet cockpit and session takeover for Antigravity, served by the local stackspirit MCP proxy.",
  "mcpServer": "stackspirit",
  "config": "mcp_config.snippet.json",
  "ui": {
    "resource": "ui://stackspirit/fleet-status",
    "tool": "fleet_dashboard",
    "entrypoints": [
      "aux_pane",
      "global"
    ]
  },
  "prompts": [
    "session_takeover"
  ],
  "icon": "icon.svg"
}
"#;

const README: &str = r#"# StackSpirit plugin for Antigravity

This bundle connects Antigravity to the local `stackspirit mcp` proxy. It adds the read-only
fleet cockpit (the `ui://stackspirit/fleet-status` MCP App, opened from the `StackSpirit`
pane or global entrypoint) and the `session_takeover` prompt.

Files:

- `plugin.json`: the manifest (name, server, UI entrypoints).
- `mcp_config.snippet.json`: the MCP server entry, with `<STACKSPIRIT_BIN>`, `<AGENT_SOCKET>`
  and `<SURFACE_ID>` placeholders.
- `icon.svg`, `icon.png`: the icon the manifest names (`"icon": "icon.svg"`).

## Install (decision)

The installer is `stackspirit plugin install antigravity`. It only writes this bundle into its
own directory (default `~/.stackspirit/plugins/antigravity`) and fills in the placeholders when
you pass `--surface`. **It never edits `~/.gemini/config/mcp_config.json`.** You merge the
printed `mcpServers.stackspirit` entry yourself, because that file also holds other servers
and Antigravity's file is not ours to rewrite.

```sh
stackspirit surface pair --session <SESSION> --kind antigravity --node <mac-name>
# --node names the Mac the surface runs on; run this on the home
stackspirit plugin install antigravity --surface <SURFACE_ID>
# merge mcp_config.snippet.json into ~/.gemini/config/mcp_config.json, restart Antigravity
```

`surface pair` refuses without `--node`. `--kind antigravity` requires a `stackspirit` binary
built from this repository or a release that contains it; an older installed binary does not
accept that kind.

`--dry-run` prints what would be written. An existing file that differs is kept unless you
pass `--force`. Nothing written holds a token or secret; the proxy reads the surface token
from the agent state.
"#;

const ICON_SVG: &[u8] = include_bytes!("../../../../../plugins/antigravity/icon.svg");
const ICON_PNG: &[u8] = include_bytes!("../../../../../plugins/antigravity/icon.png");

/// One file the installer writes.
#[derive(Debug, Serialize)]
struct PlannedFile {
    path: String,
    /// `create`, `unchanged`, `overwrite` or `skipped` (exists and differs, no `--force`).
    action: &'static str,
}

#[derive(Debug, Serialize)]
struct InstallReport {
    plugin: String,
    dir: String,
    dry_run: bool,
    files: Vec<PlannedFile>,
    merge_into: String,
    trigger_prompt: String,
}

/// Runs a `plugin` subcommand.
pub fn run(io: &mut dyn IoStreams, json: bool, command: &PluginCommand) -> Result<i32, CliError> {
    match command {
        PluginCommand::List => {
            if json {
                let text = serde_json::to_string_pretty(PLUGINS).map_err(stackspirit_protocol::ProtocolError::from)?;
                writeln!(io.out(), "{text}")?;
            } else {
                for name in PLUGINS {
                    writeln!(io.out(), "{name}")?;
                }
            }
            Ok(0)
        }
        PluginCommand::Install(args) => install(io, json, args),
    }
}

/// Renders the five bundle files for `args`.
/// Rendered files, the client config file to merge into, and the trigger prompt.
type Rendered = (Vec<(&'static str, Vec<u8>)>, String, String);

fn render(args: &PluginInstallArgs) -> Result<Rendered, CliError> {
    let surface = match args.surface.as_deref() {
        Some(value) if value.len() == 26 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()) => value.to_owned(),
        Some(value) => {
            return Err(CliError::Invalid(format!(
                "invalid surface id {value:?}; expected a 26-character ULID"
            )));
        }
        None => "<SURFACE_ID>".to_owned(),
    };
    let socket = match (&args.agent_socket, args.surface.is_some()) {
        (Some(path), _) => path.to_string_lossy().into_owned(),
        (None, true) => {
            let state = crate::ctx::resolve_state(stackspirit_store::StateKind::Agent, None)?;
            state.path.join("agent.sock").to_string_lossy().into_owned()
        }
        (None, false) => "<AGENT_SOCKET>".to_owned(),
    };
    let binary = if args.surface.is_some() {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
            .unwrap_or_else(|| "stackspirit".to_owned())
    } else {
        "<STACKSPIRIT_BIN>".to_owned()
    };
    let session = args
        .session
        .as_deref()
        .map(|value| {
            stackspirit_protocol::SessionId::parse(value)
                .map(|id| id.to_string())
                .map_err(|_| CliError::Invalid(format!("invalid session id {value:?}")))
        })
        .transpose()?;
    let config = build_handoff_config("antigravity", &surface, &socket, &binary, session.as_deref())?;
    let mut snippet =
        serde_json::to_string_pretty(&config.snippet).map_err(stackspirit_protocol::ProtocolError::from)?;
    snippet.push('\n');
    let files = vec![
        ("plugin.json", MANIFEST.as_bytes().to_vec()),
        ("README.md", README.as_bytes().to_vec()),
        ("mcp_config.snippet.json", snippet.into_bytes()),
        ("icon.svg", ICON_SVG.to_vec()),
        ("icon.png", ICON_PNG.to_vec()),
    ];
    Ok((files, config.config_file, config.trigger_prompt))
}

fn default_dir(plugin: &str) -> Result<PathBuf, CliError> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| CliError::Invalid("HOME is not set; pass --dir".to_owned()))?;
    Ok(PathBuf::from(home).join(".stackspirit").join("plugins").join(plugin))
}

fn install(io: &mut dyn IoStreams, json: bool, args: &PluginInstallArgs) -> Result<i32, CliError> {
    let plugin = args.plugin.trim().to_ascii_lowercase();
    if !PLUGINS.contains(&plugin.as_str()) {
        return Err(CliError::Invalid(format!(
            "unknown plugin {:?}; use one of: {}",
            args.plugin,
            PLUGINS.join(", ")
        )));
    }
    let dir = match &args.dir {
        Some(dir) => dir.clone(),
        None => default_dir(&plugin)?,
    };
    let (files, merge_into, trigger_prompt) = render(args)?;
    let mut planned = Vec::new();
    let mut blocked = false;
    for (name, content) in &files {
        let path = dir.join(name);
        let action = match fs::read(&path) {
            Ok(existing) if existing == *content => "unchanged",
            Ok(_) if args.force => "overwrite",
            Ok(_) => {
                blocked = true;
                "skipped"
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "create",
            Err(error) => return Err(CliError::Io(error)),
        };
        planned.push(PlannedFile {
            path: path.to_string_lossy().into_owned(),
            action,
        });
    }
    if !args.dry_run {
        fs::create_dir_all(&dir)?;
        for ((name, content), item) in files.iter().zip(&planned) {
            if matches!(item.action, "create" | "overwrite") {
                write_file(&dir.join(name), content)?;
            }
        }
    }
    let report = InstallReport {
        plugin,
        dir: dir.to_string_lossy().into_owned(),
        dry_run: args.dry_run,
        files: planned,
        merge_into,
        trigger_prompt,
    };
    if json {
        let text = serde_json::to_string_pretty(&report).map_err(stackspirit_protocol::ProtocolError::from)?;
        writeln!(io.out(), "{text}")?;
    } else {
        let verb = if args.dry_run { "Would write" } else { "Wrote" };
        writeln!(io.out(), "{verb} the {} plugin to {}:", report.plugin, report.dir)?;
        for file in &report.files {
            writeln!(io.out(), "  {:<9} {}", file.action, file.path)?;
        }
        writeln!(
            io.out(),
            "\nNot edited: {0}. Merge mcpServers.stackspirit from mcp_config.snippet.json into it, \
             restart Antigravity, then say:\n\n  {1}",
            report.merge_into,
            report.trigger_prompt
        )?;
        if blocked {
            writeln!(io.err(), "some files differ and were kept; pass --force to overwrite")?;
        }
    }
    Ok(if blocked { 1 } else { 0 })
}

fn write_file(path: &Path, content: &[u8]) -> Result<(), CliError> {
    let mut file = fs::File::create(path)?;
    file.write_all(content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate as stackspirit_cli;

    include!("../../tests/plugin.rs");
}
