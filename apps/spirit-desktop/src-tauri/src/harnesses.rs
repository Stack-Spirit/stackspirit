//! Desktop harness commands: registry CRUD, probes, and the embedded-terminal connect.
//!
//! Every registry, probe, SSH and connect-plan rule lives in `spirit-core::harnesses`.
//! This module only:
//!
//! - resolves the saved custom directory and the saved Home VPS target,
//! - opens the harness's own login command in the embedded `portable-pty` terminal (the
//!   renderer renders it with xterm.js) so OAuth, device codes and pasted keys work where
//!   they belong,
//! - spawns the temporary loopback forward a Home VPS OAuth callback needs, and
//! - on exit, tears the forward down, types the exit status and re-probes auth.
//!
//! No command returns a local path, an SSH option, a secret value or raw harness output.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use spirit_core::engine::EngineState;
use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::harnesses::{
    BundledEngineSnapshot, HarnessBinaryState, HarnessListView, HarnessManifest,
    HarnessProbeReport, HarnessProbeTarget, HarnessRegistry, HarnessTargetKind, build_connect_plan,
    classify_login_exit, probe_harness_with_bundled,
};
use spirit_core::ssh::command::CommandSpec;
use tauri::State;
use tokio::process::{Child, Command};

use crate::commands::terminal::TerminalRuntime;
use crate::error::CommandResult;
use crate::state::AppState;

const FORWARD_READY: Duration = Duration::from_secs(8);
const DEFAULT_COLS: u16 = 100;
const DEFAULT_ROWS: u16 = 28;

/// One probed harness. The renderer sends only the id and the target.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessProbeInput {
    /// Manifest id.
    pub id: String,
    /// Local or Home VPS.
    pub target: HarnessTargetKind,
}

/// One connect request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectInput {
    /// Manifest id.
    pub id: String,
    /// Local or Home VPS.
    pub target: HarnessTargetKind,
    /// Initial terminal width in cells.
    #[serde(default)]
    pub cols: Option<u16>,
    /// Initial terminal height in cells.
    #[serde(default)]
    pub rows: Option<u16>,
}

/// What the renderer receives after a connect starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectStarted {
    /// Manifest id.
    pub harness_id: String,
    /// Target where the sign-in runs.
    pub target: HarnessTargetKind,
    /// True when a login terminal was opened.
    pub auth_started: bool,
    /// True when StackSpirit opened the documentation because the harness has no login
    /// command.
    pub browser_opened: bool,
    /// The temporary loopback port, when a forward is running.
    pub forward_port: Option<u16>,
    /// The embedded terminal running the login, when one was opened.
    pub terminal_id: Option<String>,
    /// The login command shown to the owner.
    pub command: Option<String>,
    /// Safe explanation for the owner.
    pub message: String,
}

/// The renderer reports how the login terminal ended.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectFinishInput {
    /// Manifest id.
    pub id: String,
    /// Local or Home VPS.
    pub target: HarnessTargetKind,
    /// Exit status from the terminal's exit event; `None` when it was killed.
    pub exit_code: Option<i32>,
}

/// The outcome of a finished login: the typed status and a fresh probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectOutcome {
    /// True only when the login exited cleanly. Connected is decided by `report`.
    pub exited_ok: bool,
    /// Typed error when the login failed; never set on success.
    pub error: Option<spirit_core::error::SpiritError>,
    /// The re-probe taken after the login ended.
    pub report: HarnessProbeReport,
}

/// The app-wide registry of temporary loopback forwards owned by running logins.
#[derive(Debug, Default)]
pub struct HarnessConnects {
    entries: Arc<Mutex<HashMap<String, ManagedConnect>>>,
}

impl HarnessConnects {
    fn insert(&self, key: String, forward: Option<Child>) {
        // A stale entry (a login window that never reported back) is replaced; its drop
        // kills the old forward.
        let previous = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, ManagedConnect { forward });
        drop(previous);
    }

    fn release(&self, key: &str) {
        let removed = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key);
        drop(removed);
    }

    /// Stops every managed forward. Safe to call more than once.
    pub fn stop_all(&self) {
        let drained = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries.drain().map(|(_, entry)| entry).collect::<Vec<_>>()
        };
        drop(drained);
    }
}

#[derive(Debug)]
struct ManagedConnect {
    forward: Option<Child>,
}

impl Drop for ManagedConnect {
    fn drop(&mut self) {
        if let Some(child) = &mut self.forward {
            let _ = child.start_kill();
        }
    }
}

#[tauri::command]
pub fn harnesses_list() -> CommandResult<HarnessListView> {
    HarnessRegistry::for_home()?.list()
}

#[tauri::command]
pub fn harnesses_save_custom(manifest: HarnessManifest) -> CommandResult<HarnessManifest> {
    HarnessRegistry::for_home()?.save_custom(manifest)
}

#[tauri::command]
pub fn harnesses_delete_custom(id: String) -> CommandResult<bool> {
    HarnessRegistry::for_home()?.delete_custom(&id)
}

#[tauri::command]
pub async fn harnesses_probe(
    state: State<'_, AppState>,
    input: HarnessProbeInput,
) -> CommandResult<HarnessProbeReport> {
    let registry = HarnessRegistry::for_home()?;
    let manifest = find_manifest(&registry, &input.id)?;
    let target = probe_target(state.inner(), input.target)?;
    let bundled = bundled_snapshot(state.inner()).await;
    let probe =
        probe_harness_with_bundled(&manifest, &target, state.runner(), Some(&bundled)).await;
    let plan = build_connect_plan(&manifest, &target, &probe)?;
    Ok(HarnessProbeReport {
        probe,
        plan: plan.view(),
    })
}

#[tauri::command]
pub async fn harnesses_connect_start(
    state: State<'_, AppState>,
    connects: State<'_, HarnessConnects>,
    terminals: State<'_, TerminalRuntime>,
    input: HarnessConnectInput,
) -> CommandResult<HarnessConnectStarted> {
    let registry = HarnessRegistry::for_home()?;
    let manifest = find_manifest(&registry, &input.id)?;
    let target = probe_target(state.inner(), input.target)?;
    let bundled = bundled_snapshot(state.inner()).await;
    let probe =
        probe_harness_with_bundled(&manifest, &target, state.runner(), Some(&bundled)).await;
    let plan = build_connect_plan(&manifest, &target, &probe)?;

    if matches!(probe.binary, HarnessBinaryState::Missing) {
        let hint = plan.install_command.as_ref().map_or_else(
            || format!("Install {} on the target and retry.", manifest.binary),
            |command| format!("Install it on the target, then retry: {command}"),
        );
        return Err(SpiritError::new(
            SpiritErrorCode::Refused,
            format!(
                "{} is not installed on {}",
                manifest.binary,
                target.kind().label()
            ),
        )
        .with_hint(hint));
    }

    let key = connect_key(&manifest.id, target.kind());
    let Some(login) = &plan.login_spec else {
        let browser_opened = open_url(&manifest.docs_url);
        return Ok(HarnessConnectStarted {
            harness_id: manifest.id,
            target: target.kind(),
            auth_started: false,
            browser_opened,
            forward_port: None,
            terminal_id: None,
            command: None,
            message: format!(
                "{} has no sign-in command StackSpirit can run. Opened its documentation.",
                manifest.name
            ),
        });
    };

    // A Home VPS OAuth callback needs the temporary loopback forward; the browser on this
    // Mac then reaches the harness running on the Home.
    let mut forward_child = None;
    if let Some(forward) = &plan.forward {
        let mut child = spawn_forward(&forward.spec)?;
        wait_for_forward(&mut child, forward.port).await?;
        forward_child = Some(child);
    }

    let login = login.clone();
    let cols = input.cols.unwrap_or(DEFAULT_COLS);
    let rows = input.rows.unwrap_or(DEFAULT_ROWS);
    let opened = match terminals.open_command(login, cols, rows).await {
        Ok(opened) => opened,
        Err(error) => {
            drop(forward_child);
            return Err(error);
        }
    };

    let forward_port = plan.forward.as_ref().map(|forward| forward.port);
    connects.insert(key, forward_child);
    let command = plan.auth_command.clone();
    let message = format!(
        "Running {} in a terminal on {}. Finish the sign-in there.",
        command.as_deref().unwrap_or("the harness sign-in"),
        target.kind().label()
    );
    Ok(HarnessConnectStarted {
        harness_id: manifest.id,
        target: target.kind(),
        auth_started: true,
        browser_opened: false,
        forward_port,
        terminal_id: Some(opened.terminal_id),
        command,
        message,
    })
}

/// Ends a login: stops the forward, types the exit status and re-probes auth so the
/// catalog flips to `connected` only when the probe proves it.
#[tauri::command]
pub async fn harnesses_connect_finish(
    state: State<'_, AppState>,
    connects: State<'_, HarnessConnects>,
    input: HarnessConnectFinishInput,
) -> CommandResult<HarnessConnectOutcome> {
    let registry = HarnessRegistry::for_home()?;
    let manifest = find_manifest(&registry, &input.id)?;
    let target = probe_target(state.inner(), input.target)?;
    connects.release(&connect_key(&manifest.id, target.kind()));
    let login = classify_login_exit(&manifest.name, input.exit_code);
    let bundled = bundled_snapshot(state.inner()).await;
    let probe =
        probe_harness_with_bundled(&manifest, &target, state.runner(), Some(&bundled)).await;
    let plan = build_connect_plan(&manifest, &target, &probe)?;
    Ok(HarnessConnectOutcome {
        exited_ok: login.is_ok(),
        error: login.err(),
        report: HarnessProbeReport {
            probe,
            plan: plan.view(),
        },
    })
}

/// What the supervisor knows about the bundled engine: healthy plus the connected provider
/// names. Only used for the local OpenCode card.
pub(crate) async fn bundled_snapshot(state: &AppState) -> BundledEngineSnapshot {
    let status = state.core().await.engine_status();
    BundledEngineSnapshot {
        healthy: matches!(status.state, EngineState::Ready),
        connected_providers: status
            .providers
            .iter()
            .filter(|provider| provider.connected)
            .map(|provider| provider.label.clone())
            .collect(),
    }
}

fn connect_key(id: &str, target: HarnessTargetKind) -> String {
    format!("{id}:{}", target.as_str())
}

fn find_manifest(registry: &HarnessRegistry, id: &str) -> CommandResult<HarnessManifest> {
    registry
        .get(id)?
        .ok_or_else(|| SpiritError::not_found(&format!("harness {id}")))
}

pub(crate) fn probe_target(
    state: &AppState,
    target: HarnessTargetKind,
) -> CommandResult<HarnessProbeTarget> {
    match target {
        HarnessTargetKind::Local => Ok(HarnessProbeTarget::Local),
        HarnessTargetKind::HomeVps => {
            let host = state.active_host().ok_or_else(|| {
                SpiritError::new(
                    SpiritErrorCode::Conflict,
                    "connect to a Home VPS before probing remote harnesses",
                )
                .with_hint("Use the sidebar to connect a saved server, then retry.")
            })?;
            Ok(HarnessProbeTarget::HomeVps {
                target: host.ssh.clone(),
                options: state.ssh_options(host.identity_file.clone()),
            })
        }
    }
}

fn spawn_forward(spec: &CommandSpec) -> CommandResult<Child> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    command
        .spawn()
        .map_err(|error| SpiritError::io(&format!("starting {}", spec.program), &error))
}

async fn wait_for_forward(child: &mut Child, port: u16) -> CommandResult<()> {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = tokio::time::Instant::now() + FORWARD_READY;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(SpiritError::new(
                SpiritErrorCode::Remote,
                format!("the loopback forward exited before it opened port {port} ({status})"),
            )
            .with_hint("Check the SSH connection and whether the local port is already in use."));
        }
        if std::net::TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    let _ = child.start_kill();
    Err(SpiritError::new(
        SpiritErrorCode::RemoteTimeout,
        format!("the loopback forward did not open 127.0.0.1:{port}"),
    )
    .retryable()
    .with_hint("Check the SSH connection and retry; StackSpirit never asks for a manual tunnel."))
}

/// Opens one http(s) URL with the OS handler. A non-http scheme is refused.
fn open_url(url: &str) -> bool {
    if !(url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
        || url.starts_with("http://[::1]:"))
    {
        return false;
    }
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_url_refuses_a_non_http_scheme() {
        assert!(!open_url("file:///etc/passwd"));
        assert!(!open_url("javascript:alert(1)"));
        assert!(!open_url("http://example.com"));
    }

    #[test]
    fn the_connect_key_is_per_harness_and_target() {
        assert_eq!(
            connect_key("opencode", HarnessTargetKind::Local),
            "opencode:local"
        );
        assert_eq!(
            connect_key("opencode", HarnessTargetKind::HomeVps),
            "opencode:home_vps"
        );
    }
}
