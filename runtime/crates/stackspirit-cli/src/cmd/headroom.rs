//! `stackspirit headroom status|install|enable|disable|stats` — the managed Headroom sidecar.
//!
//! Headroom is installed with `uv tool install headroom-ai` and runs as a loopback
//! `headroom proxy --mode cache`; it is never bundled. Routing is fail-open.

use clap::{Args, Subcommand};
use stackspirit_core::headroom::Headroom;

use crate::output::print_json;
use crate::{CliError, Ctx, IoStreams};

/// Arguments for `stackspirit headroom`.
#[derive(Debug, Clone, Args)]
pub struct HeadroomArgs {
    /// The headroom action.
    #[command(subcommand)]
    pub command: HeadroomCommand,
}

/// `stackspirit headroom` actions.
#[derive(Debug, Clone, Subcommand)]
pub enum HeadroomCommand {
    /// Show enabled/healthy state, mode, compressors and token savings.
    Status,
    /// Install the sidecar with `uv tool install headroom-ai`.
    Install,
    /// Route chat/worker traffic through the proxy (fail-open) and start it.
    Enable,
    /// Stop routing through the proxy.
    Disable,
    /// Show live token-savings and cache-protection stats.
    Stats,
}

/// Runs `stackspirit headroom`.
pub fn run(ctx: &Ctx, io: &mut dyn IoStreams, args: &HeadroomArgs) -> Result<i32, CliError> {
    let headroom = Headroom::new(ctx.deps());
    let status = match args.command {
        HeadroomCommand::Status => headroom.status(),
        HeadroomCommand::Stats => headroom.stats(),
        HeadroomCommand::Install => headroom.install()?,
        HeadroomCommand::Enable => headroom.enable()?,
        HeadroomCommand::Disable => headroom.disable()?,
    };
    let value = serde_json::to_value(&status).map_err(|e| CliError::Invalid(e.to_string()))?;
    if ctx.json() {
        print_json(io, &value)?;
    } else {
        writeln!(
            io.out(),
            "headroom: enabled={} installed={} healthy={} routing={} mode={} tokens_saved={} compression_ratio={}",
            status.enabled,
            status.installed,
            status.healthy,
            status.routing,
            status.mode,
            status.tokens_saved,
            status.compression_ratio.map_or("n/a".to_owned(), |r| format!("{r:.2}")),
        )?;
    }
    Ok(0)
}
