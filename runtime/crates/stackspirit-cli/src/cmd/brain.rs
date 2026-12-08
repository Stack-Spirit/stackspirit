//! `stackspirit brain status|snapshot|recall|retain|reflect|graph|install|model|doctor|shim` — the shared Brain.
//!
//! Writes (`retain`, `reflect`, `install`) are for the interactive/orchestrator CLI; a worker
//! reaches the Brain read-only through the MCP `brain_recall` tool.

use clap::{Args, Subcommand};
use std::sync::Arc;

use stackspirit_core::brain::model::{self, BrainModelChoice, ModelRef, env_key};
use stackspirit_core::brain::shim::{OpencodeCompleter, OpencodeDaemon, ShimServer};
use stackspirit_core::brain::{Brain, BrainScope, RetainKind};

use crate::output::print_json;
use crate::{CliError, Ctx, IoStreams};

/// Arguments for `stackspirit brain`.
#[derive(Debug, Clone, Args)]
pub struct BrainArgs {
    /// Brain scope: `global` or a project name.
    #[arg(long, global = true, value_name = "SCOPE", default_value = "global")]
    pub scope: String,
    /// The brain action.
    #[command(subcommand)]
    pub command: BrainCommand,
}

/// `stackspirit brain` actions.
#[derive(Debug, Clone, Subcommand)]
pub enum BrainCommand {
    /// Show the sidecar state, hot-tier sizes and retained counts.
    Status,
    /// Print the compact Brain Snapshot (mental model + hot tier).
    Snapshot,
    /// Recall memories (Hindsight when installed, else the local index).
    Recall {
        /// Search text.
        query: String,
        /// Most hits to return.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Retain a note, decision or fact.
    Retain {
        /// Content to retain (secrets are redacted).
        content: String,
        /// `note`, `decision` or `fact`.
        #[arg(long, default_value = "note")]
        kind: String,
    },
    /// Refresh the standing mental model.
    Reflect,
    /// Print the Brain as a nodes/edges graph; `--query` highlights the matching subgraph.
    Graph {
        /// Highlight nodes matching this text plus their 1-hop neighbours.
        #[arg(long, value_name = "TEXT")]
        query: Option<String>,
    },
    /// Install the Hindsight sidecar (`uv tool install hindsight-embed hindsight-cli`).
    Install,
    /// Show or set the Brain / Hindsight model (same `provider/model` ids as the OpenCode picker).
    Model {
        /// What to do.
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Check Hindsight status; `--repair` installs what is missing and re-syncs the profile.
    Doctor {
        /// Apply the repair instead of only reporting.
        #[arg(long)]
        repair: bool,
    },
    /// Run the warm-session shim (loopback OpenAI-compatible, backed by `opencode serve`).
    Shim {
        /// Loopback URL of the running `opencode serve` daemon.
        #[arg(long, value_name = "URL")]
        opencode_url: String,
        /// Environment variable holding the daemon's password (the value is never printed).
        #[arg(long, value_name = "ENV")]
        password_env: Option<String>,
        /// Shim port (0 picks a free one).
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
}

/// `stackspirit brain model` actions.
#[derive(Debug, Clone, Subcommand)]
pub enum ModelAction {
    /// Print the saved choice.
    Show,
    /// Use the default (OpenCode's free Zen model) and sync Hindsight.
    Default,
    /// Use `provider/model` and sync Hindsight.
    Set {
        /// `provider/model`, e.g. `deepseek/deepseek-chat`.
        model: String,
    },
    /// Opt out of any provider: no semantic graph.
    LocalOnly,
}

fn hindsight_dir() -> Result<std::path::PathBuf, CliError> {
    Brain::default_hindsight_dir().ok_or_else(|| CliError::Invalid("$HOME is not set".to_owned()))
}

fn loopback_parts(url: &str) -> Result<(String, u16), CliError> {
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or("");
    let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "80"));
    match (host, port.parse::<u16>()) {
        ("127.0.0.1" | "localhost", Ok(port)) => Ok(("127.0.0.1".to_owned(), port)),
        _ => Err(CliError::Invalid(
            "--opencode-url must be a loopback http://127.0.0.1:<port> URL".to_owned(),
        )),
    }
}

fn run_shim(
    brain: &Brain<'_>,
    url: &str,
    password_env: Option<&str>,
    port: u16,
) -> Result<serde_json::Value, CliError> {
    let Some(BrainModelChoice::Hindsight { model: chosen }) = model::read_choice(brain.deps_ref())? else {
        return Err(CliError::Invalid(
            "select a Brain model first: `stackspirit brain model set provider/model`".to_owned(),
        ));
    };
    let (host, oc_port) = loopback_parts(url)?;
    let daemon = OpencodeDaemon {
        host,
        port: oc_port,
        password: password_env.and_then(env_key),
    };
    let completer = Arc::new(OpencodeCompleter::new(daemon, ModelRef::parse(&chosen)?));
    let token = stackspirit_core::brain::shim::new_token();
    let server = ShimServer::start(port, token.clone(), chosen.clone(), completer)?;
    let endpoint = serde_json::json!({"base_url": server.base_url(), "token": token});
    let path = model::shim_endpoint_path(brain.deps_ref());
    std::fs::write(&path, endpoint.to_string()).map_err(|e| CliError::Invalid(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    brain.apply_model(&hindsight_dir()?, &chosen, &|_| None)?;
    eprintln!(
        "brain shim for {chosen} listening on {} (ctrl-c to stop)",
        server.base_url()
    );
    server.wait();
    Ok(serde_json::json!({"stopped": true}))
}

/// Runs `stackspirit brain`.
pub fn run(ctx: &Ctx, io: &mut dyn IoStreams, args: &BrainArgs) -> Result<i32, CliError> {
    let brain = Brain::new(ctx.deps(), BrainScope::parse(&args.scope)?);
    let value = match &args.command {
        BrainCommand::Status => brain.status()?,
        BrainCommand::Snapshot => {
            serde_json::to_value(brain.snapshot()?).map_err(|e| CliError::Invalid(e.to_string()))?
        }
        BrainCommand::Recall { query, limit } => {
            serde_json::to_value(brain.recall(query, *limit)?).map_err(|e| CliError::Invalid(e.to_string()))?
        }
        BrainCommand::Retain { content, kind } => {
            let outcome = brain.retain(content, RetainKind::parse(kind)?, "cli")?;
            serde_json::to_value(outcome).map_err(|e| CliError::Invalid(e.to_string()))?
        }
        BrainCommand::Reflect => brain.reflect()?,
        BrainCommand::Graph { query } => {
            serde_json::to_value(brain.graph(query.as_deref())?).map_err(|e| CliError::Invalid(e.to_string()))?
        }
        BrainCommand::Model { action } => match action {
            ModelAction::Show => {
                serde_json::to_value(model::read_choice(ctx.deps())?).map_err(|e| CliError::Invalid(e.to_string()))?
            }
            ModelAction::Default => {
                let outcome = brain.apply_model(&hindsight_dir()?, model::DEFAULT_BRAIN_MODEL, &|name| {
                    model::env_or_vault_key(ctx.deps(), name)
                })?;
                serde_json::to_value(outcome).map_err(|e| CliError::Invalid(e.to_string()))?
            }
            ModelAction::Set { model } => {
                let outcome = brain.apply_model(&hindsight_dir()?, model, &|name| {
                    model::env_or_vault_key(ctx.deps(), name)
                })?;
                serde_json::to_value(outcome).map_err(|e| CliError::Invalid(e.to_string()))?
            }
            ModelAction::LocalOnly => {
                brain.use_local_only(&hindsight_dir()?)?;
                serde_json::json!({"mode": "local_only"})
            }
        },
        BrainCommand::Doctor { repair } => {
            let report = brain.doctor(*repair, &|name| model::env_or_vault_key(ctx.deps(), name))?;
            serde_json::to_value(report).map_err(|e| CliError::Invalid(e.to_string()))?
        }
        BrainCommand::Shim {
            opencode_url,
            password_env,
            port,
        } => run_shim(&brain, opencode_url, password_env.as_deref(), *port)?,
        BrainCommand::Install => {
            let state = brain.install()?;
            serde_json::to_value(state).map_err(|e| CliError::Invalid(e.to_string()))?
        }
    };
    if ctx.json() {
        print_json(io, &value)?;
    } else {
        let text = serde_json::to_string_pretty(&value).map_err(|e| CliError::Invalid(e.to_string()))?;
        writeln!(io.out(), "{text}")?;
    }
    Ok(0)
}
