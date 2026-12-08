//! Settings-overhaul commands: the developer-CLI scanner and the harness-scoped MCP
//! inventory. All rules live in `spirit-core` (`clis`, `harness_mcp`); this module only
//! resolves the target (This Mac or the connected Home) and forwards.
//!
//! No command returns a path, a token, an env/header value or raw CLI output.

use serde::Deserialize;
use spirit_core::clis::{CliScanReport, UnifiedCliReport, scan_clis as core_scan_clis};
use spirit_core::harness_mcp::{
    McpInventory, config_io_for, list_harness_mcps as core_list, toggle_harness_mcp as core_toggle,
};
use spirit_core::harnesses::HarnessTargetKind;
use spirit_core::settings_cache::{
    ConnectionScope, HarnessConnectionEntry, SettingsCacheStore,
    disconnect_harness as core_disconnect, load_cached_clis as core_cached_clis,
    load_cached_harnesses as core_cached_harnesses, rescan_clis as core_rescan_clis,
    rescan_harnesses as core_rescan_harnesses,
};
use tauri::State;

use crate::error::CommandResult;
use crate::harnesses::{bundled_snapshot, probe_target};
use crate::state::AppState;

/// Which machine to read.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetInput {
    /// Local or Home VPS.
    pub target: HarnessTargetKind,
}

/// One attach/detach request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleHarnessMcpInput {
    /// Local or Home VPS.
    pub target: HarnessTargetKind,
    /// Harness id whose config changes.
    pub harness_id: String,
    /// MCP server name.
    pub server_name: String,
    /// True to attach, false to detach.
    pub enabled: bool,
    /// Harness id to copy the server from when attaching; defaults to any harness that
    /// has it.
    #[serde(default)]
    pub source_harness_id: Option<String>,
}

#[tauri::command]
pub async fn scan_clis(
    state: State<'_, AppState>,
    input: TargetInput,
) -> CommandResult<CliScanReport> {
    let target = probe_target(state.inner(), input.target)?;
    Ok(core_scan_clis(&target, state.runner()).await)
}

#[tauri::command]
pub async fn list_harness_mcps(
    state: State<'_, AppState>,
    input: TargetInput,
) -> CommandResult<McpInventory> {
    let target = probe_target(state.inner(), input.target)?;
    let io = config_io_for(&target, state.runner())?;
    Ok(core_list(io.as_ref(), input.target).await)
}

#[tauri::command]
pub async fn toggle_harness_mcp(
    state: State<'_, AppState>,
    input: ToggleHarnessMcpInput,
) -> CommandResult<McpInventory> {
    let target = probe_target(state.inner(), input.target)?;
    let io = config_io_for(&target, state.runner())?;
    core_toggle(
        io.as_ref(),
        input.target,
        &input.harness_id,
        &input.server_name,
        input.enabled,
        input.source_harness_id.as_deref(),
    )
    .await
}

/// One disconnect request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisconnectHarnessInput {
    /// Harness id.
    pub id: String,
    /// `both`, `local` or `remote`.
    pub target: ConnectionScope,
}

/// Cached CLI scan for both machines; instant, never probes.
#[tauri::command]
pub fn load_cached_clis() -> CommandResult<Option<UnifiedCliReport>> {
    Ok(core_cached_clis(&SettingsCacheStore::for_home()?))
}

/// Cached harness connection states; instant, never probes.
#[tauri::command]
pub async fn load_cached_harnesses(
    state: State<'_, AppState>,
) -> CommandResult<Vec<HarnessConnectionEntry>> {
    let bundled = bundled_snapshot(state.inner()).await.healthy;
    Ok(core_cached_harnesses(
        &SettingsCacheStore::for_home()?,
        bundled,
    ))
}

/// Rescans This Mac and the connected Home, persists and returns the unified report.
#[tauri::command]
pub async fn rescan_clis(state: State<'_, AppState>) -> CommandResult<UnifiedCliReport> {
    let remote = probe_target(state.inner(), HarnessTargetKind::HomeVps).ok();
    core_rescan_clis(
        &SettingsCacheStore::for_home()?,
        remote.as_ref(),
        state.runner(),
    )
    .await
}

/// Re-probes every harness on both machines, persists and returns the connection states.
#[tauri::command]
pub async fn probe_harnesses(
    state: State<'_, AppState>,
) -> CommandResult<Vec<HarnessConnectionEntry>> {
    let manifests = spirit_core::harnesses::HarnessRegistry::for_home()?
        .list()?
        .harnesses;
    let remote = probe_target(state.inner(), HarnessTargetKind::HomeVps).ok();
    let bundled = bundled_snapshot(state.inner()).await;
    core_rescan_harnesses(
        &SettingsCacheStore::for_home()?,
        &manifests,
        remote.as_ref(),
        state.runner(),
        Some(&bundled),
    )
    .await
}

/// Detaches a harness on `both`, `local` or `remote`. Bundled OpenCode is refused.
#[tauri::command]
pub async fn disconnect_harness(
    state: State<'_, AppState>,
    input: DisconnectHarnessInput,
) -> CommandResult<Vec<HarnessConnectionEntry>> {
    let bundled = bundled_snapshot(state.inner()).await.healthy;
    core_disconnect(
        &SettingsCacheStore::for_home()?,
        &input.id,
        input.target,
        bundled,
    )
}
