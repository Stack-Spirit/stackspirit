//! Desktop CLI & MCP tools commands: catalog, probe, connect, custom CRUD and the
//! one-click StackSpirit MCP install.
//!
//! The catalog, validation, TOML persistence and Mac/Home status board live in
//! `spirit-core::tools`; probes and sign-in plans reuse `spirit-core::harnesses`. This
//! module only resolves the saved Home VPS, spawns the shell-free sign-in command and the
//! temporary loopback forward, and merges client config files.
//!
//! No command returns a local path, an SSH option, raw command output, a secret value or
//! an OAuth token. A probe only runs `<binary> --version` and fixed status checks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::harnesses::{
    HarnessAuthMode, HarnessAuthState, HarnessBinaryState, HarnessManifest, HarnessProbe,
    HarnessProbeTarget, HarnessProtocol, HarnessReadiness, HarnessSurface, build_connect_plan,
    loopback_forward_plan, probe_harness,
};
use spirit_core::tools::{
    McpTransport, ToolConnectionState, ToolConnections, ToolEntry, ToolRegistry, ToolStatus,
    ToolTarget,
};
use tauri::State;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

use crate::error::CommandResult;
use crate::state::AppState;

const URL_WAIT: Duration = Duration::from_secs(15);
const FORWARD_READY: Duration = Duration::from_secs(8);
const MONITOR_INTERVAL: Duration = Duration::from_millis(250);

/// Remote OAuth endpoint of the hosted StackSpirit MCP.
pub const STACKSPIRIT_MCP_URL: &str = "https://mcp.stackspirit.io/mcp";
const MCP_SERVER_NAME: &str = "stackspirit";

/// App-wide Mac/Home status board and running sign-ins.
#[derive(Debug, Default)]
pub struct ToolsRuntime {
    board: Mutex<ToolConnections>,
    connects: Arc<Mutex<HashMap<String, Vec<Child>>>>,
}

impl ToolsRuntime {
    fn board(&self) -> std::sync::MutexGuard<'_, ToolConnections> {
        self.board
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stops every running sign-in and forward. Safe to call more than once.
    pub fn stop_all(&self) {
        let drained = {
            let mut map = self
                .connects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain()
                .map(|(_, children)| children)
                .collect::<Vec<_>>()
        };
        drop(drained); // `kill_on_drop` terminates each child.
    }

    fn insert(&self, key: String, children: Vec<Child>) {
        if children.is_empty() {
            return;
        }
        self.connects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone(), children);
        let map = self.connects.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(MONITOR_INTERVAL).await;
                let mut guard = map
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(children) = guard.get_mut(&key) else {
                    return;
                };
                // The sign-in (first child) ending, or any child dying, tears the rest down.
                if children
                    .iter_mut()
                    .any(|child| !matches!(child.try_wait(), Ok(None)))
                {
                    guard.remove(&key);
                    return;
                }
            }
        });
    }

    fn running(&self, key: &str) -> bool {
        self.connects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(key)
    }
}

/// One catalog row as the renderer sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolView {
    /// The entry.
    #[serde(flatten)]
    pub entry: ToolEntry,
    /// Selected target.
    pub target: ToolTarget,
    /// Mac and Home status.
    pub status: ToolStatus,
}

/// The full tools listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsListView {
    /// Built-ins first, then custom entries.
    pub tools: Vec<ToolView>,
    /// Safe warnings for skipped custom files.
    pub warnings: Vec<String>,
    /// True when a Home VPS is currently connected.
    pub home_connected: bool,
}

/// Probe request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolProbeInput {
    /// Tool id.
    pub id: String,
    /// Which sides to probe; defaults to both.
    #[serde(default)]
    pub target: ToolTarget,
}

/// Connect request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolConnectInput {
    /// Tool id.
    pub id: String,
    /// Chosen target.
    #[serde(default)]
    pub target: ToolTarget,
}

/// Path-free, output-free probe of one side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSideProbe {
    /// Whether this side was actually checked.
    pub checked: bool,
    /// Binary presence.
    pub binary: HarnessBinaryState,
    /// First safe version line.
    pub version: Option<String>,
    /// Readiness summary.
    pub readiness: HarnessReadiness,
    /// Safe explanation.
    pub detail: String,
}

impl ToolSideProbe {
    fn skipped(detail: &str) -> Self {
        Self {
            checked: false,
            binary: HarnessBinaryState::Unknown,
            version: None,
            readiness: HarnessReadiness::Unknown,
            detail: detail.to_owned(),
        }
    }
}

/// Probe result for a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolProbeReport {
    /// Tool id.
    pub id: String,
    /// Mac side.
    pub mac: ToolSideProbe,
    /// Home side.
    pub home: ToolSideProbe,
    /// Updated status.
    pub status: ToolStatus,
}

/// Connect result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolConnectResult {
    /// Tool id.
    pub id: String,
    /// Target that was used.
    pub target: ToolTarget,
    /// Updated status.
    pub status: ToolStatus,
    /// True when a sign-in command was spawned.
    pub auth_started: bool,
    /// True when a browser URL was opened.
    pub browser_opened: bool,
    /// Temporary loopback forward port, when one runs.
    pub forward_port: Option<u16>,
    /// One safe line per side.
    pub messages: Vec<String>,
}

/// Clients the StackSpirit MCP can be installed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpClient {
    /// Claude Desktop.
    ClaudeDesktop,
    /// Claude Code.
    ClaudeCode,
    /// Antigravity Desktop.
    Antigravity,
    /// Cursor.
    Cursor,
    /// OpenCode.
    Opencode,
}

impl McpClient {
    fn label(self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "Claude Desktop",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity Desktop",
            Self::Cursor => "Cursor",
            Self::Opencode => "OpenCode",
        }
    }

    /// The JSON object key that holds the server map.
    fn container(self) -> &'static str {
        match self {
            Self::Opencode => "mcp",
            _ => "mcpServers",
        }
    }
}

/// Local stdio or hosted OAuth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpInstallMode {
    /// Account-free local `stackspirit mcp` over stdio.
    Local,
    /// Hosted endpoint with OAuth handled by the client.
    Remote,
}

/// Install request.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpInstallInput {
    /// Client to configure.
    pub client: McpClient,
    /// Install mode.
    pub mode: McpInstallMode,
}

/// Install result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInstallResult {
    /// Client.
    pub client: McpClient,
    /// Mode.
    pub mode: McpInstallMode,
    /// True when an entry was written; false when one already existed (left untouched).
    pub installed: bool,
    /// Safe message. Never contains a path.
    pub message: String,
}

#[tauri::command]
pub fn tools_list(
    state: State<'_, AppState>,
    runtime: State<'_, ToolsRuntime>,
) -> CommandResult<ToolsListView> {
    let view = ToolRegistry::for_home()?.list()?;
    let board = runtime.board();
    Ok(ToolsListView {
        tools: view
            .tools
            .into_iter()
            .map(|entry| ToolView {
                target: board.target(&entry.id),
                status: board.status(&entry.id),
                entry,
            })
            .collect(),
        warnings: view.warnings,
        home_connected: state.active_host().is_some(),
    })
}

#[tauri::command]
pub async fn tools_probe(
    state: State<'_, AppState>,
    runtime: State<'_, ToolsRuntime>,
    input: ToolProbeInput,
) -> CommandResult<ToolProbeReport> {
    let entry = find_entry(&input.id)?;
    runtime.board().set_target(&entry.id, input.target)?;
    let mut mac = ToolSideProbe::skipped("Not selected.");
    let mut home = ToolSideProbe::skipped("Not selected.");
    let (mut mac_state, mut home_state) = (None, None);
    if input.target.includes_local() {
        let (side, next) = probe_side(&entry, &HarnessProbeTarget::Local, &state).await;
        mac = side;
        mac_state = next;
    }
    if input.target.includes_home() {
        match home_target(&state) {
            Ok(target) => {
                let (side, next) = probe_side(&entry, &target, &state).await;
                home = side;
                home_state = next;
            }
            Err(_) => {
                home = ToolSideProbe::skipped("Connect a Home VPS to check it.");
            }
        }
    }
    let status = runtime
        .board()
        .record_connect(&entry.id, mac_state, home_state)?;
    Ok(ToolProbeReport {
        id: entry.id,
        mac,
        home,
        status,
    })
}

#[tauri::command]
pub async fn tools_connect(
    state: State<'_, AppState>,
    runtime: State<'_, ToolsRuntime>,
    input: ToolConnectInput,
) -> CommandResult<ToolConnectResult> {
    let entry = find_entry(&input.id)?;
    runtime.board().set_target(&entry.id, input.target)?;
    let mut out = ToolConnectResult {
        id: entry.id.clone(),
        target: input.target,
        status: ToolStatus::default(),
        auth_started: false,
        browser_opened: false,
        forward_port: None,
        messages: Vec::new(),
    };
    let (mut mac_state, mut home_state) = (None, None);

    if input.target.includes_local() {
        let side = connect_side(&entry, &HarnessProbeTarget::Local, &state, &runtime).await;
        mac_state = Some(side.state);
        side.merge_into(&mut out, "Mac");
    }
    if input.target.includes_home() {
        match home_target(&state) {
            Ok(target) => {
                let side = connect_side(&entry, &target, &state, &runtime).await;
                home_state = Some(side.state);
                side.merge_into(&mut out, "Home");
            }
            Err(error) if input.target == ToolTarget::Home => return Err(error),
            Err(_) => out
                .messages
                .push("Home: skipped; connect a Home VPS first.".to_owned()),
        }
    }
    out.status = runtime
        .board()
        .record_connect(&entry.id, mac_state, home_state)?;
    Ok(out)
}

#[tauri::command]
pub fn tools_save_custom(entry: ToolEntry) -> CommandResult<ToolEntry> {
    ToolRegistry::for_home()?.save_custom(entry)
}

#[tauri::command]
pub fn tools_delete_custom(runtime: State<'_, ToolsRuntime>, id: String) -> CommandResult<bool> {
    let removed = ToolRegistry::for_home()?.delete_custom(&id)?;
    if removed {
        runtime.board().disconnect(&id);
    }
    Ok(removed)
}

#[tauri::command]
pub fn tools_install_stackspirit_mcp(input: McpInstallInput) -> CommandResult<McpInstallResult> {
    let path = client_config_path(input.client)?;
    install_mcp(&path, input.client, input.mode)
}

fn find_entry(id: &str) -> CommandResult<ToolEntry> {
    ToolEntry::validate_id(id)?;
    ToolRegistry::for_home()?
        .list()?
        .tools
        .into_iter()
        .find(|tool| tool.id == id)
        .ok_or_else(|| SpiritError::not_found(&format!("tool {id}")))
}

fn home_target(state: &AppState) -> CommandResult<HarnessProbeTarget> {
    let host = state.active_host().ok_or_else(|| {
        SpiritError::new(
            SpiritErrorCode::Conflict,
            "connect to a Home VPS before using a remote tool",
        )
        .with_hint("Use the sidebar to connect a saved server, then retry.")
    })?;
    Ok(HarnessProbeTarget::HomeVps {
        target: host.ssh.clone(),
        options: state.ssh_options(host.identity_file.clone()),
    })
}

/// Maps a tool onto the probe manifest: the CLI half when present, otherwise the MCP
/// stdio launcher. `None` for a remote-only MCP, which has nothing to probe.
fn probe_manifest(entry: &ToolEntry) -> Option<HarnessManifest> {
    let (binary, install_cmd, auth_cmd) = if let Some(cli) = &entry.cli {
        (
            cli.binary.clone(),
            cli.install_cmd.clone(),
            cli.auth_cmd.clone(),
        )
    } else {
        let mcp = entry.mcp.as_ref()?;
        let command = mcp.command.trim();
        if mcp.transport != McpTransport::Stdio
            || command.is_empty()
            || command.chars().any(|c| c.is_whitespace() || c == '/')
        {
            return None;
        }
        (command.to_owned(), String::new(), String::new())
    };
    Some(HarnessManifest {
        id: entry.id.clone(),
        name: entry.name.clone(),
        binary,
        install_cmd,
        auth_cmd,
        chat_argv: Vec::new(),
        protocol: HarnessProtocol::CliPty,
        surface: HarnessSurface::WorkersOnlyTerminal,
        supports_embedded_chat: false,
        auth_modes: vec![HarnessAuthMode::Subscription],
        tos_note: String::new(),
        docs_url: String::new(),
        oauth_callback_port: None,
        builtin: false,
        continuity: Vec::new(),
    })
}

/// Probes one side and derives the status that probe proves, if any.
async fn probe_side(
    entry: &ToolEntry,
    target: &HarnessProbeTarget,
    state: &AppState,
) -> (ToolSideProbe, Option<ToolConnectionState>) {
    let Some(manifest) = probe_manifest(entry) else {
        return (
            ToolSideProbe::skipped("Remote MCP: sign-in happens in the client that uses it."),
            None,
        );
    };
    let probe = probe_harness(&manifest, target, state.runner()).await;
    let next = status_from_probe(&manifest, &probe);
    let detail = match probe.binary {
        HarnessBinaryState::Missing => format!("{} is not installed here.", manifest.binary),
        _ => probe.auth_detail.clone(),
    };
    (
        ToolSideProbe {
            checked: true,
            binary: probe.binary,
            version: probe.version,
            readiness: probe.readiness,
            detail,
        },
        next,
    )
}

/// `None` leaves the previous state: an unknown auth check proves nothing either way.
fn status_from_probe(
    manifest: &HarnessManifest,
    probe: &HarnessProbe,
) -> Option<ToolConnectionState> {
    match (probe.binary, probe.auth) {
        (HarnessBinaryState::Missing, _) => Some(ToolConnectionState::NotConnected),
        (HarnessBinaryState::Found, HarnessAuthState::Configured) => {
            Some(ToolConnectionState::Connected)
        }
        (HarnessBinaryState::Found, HarnessAuthState::Missing) => {
            Some(ToolConnectionState::NotConnected)
        }
        (HarnessBinaryState::Found, HarnessAuthState::Unknown)
            if manifest.auth_cmd.trim().is_empty() =>
        {
            Some(ToolConnectionState::Connected)
        }
        _ => None,
    }
}

struct SideOutcome {
    state: ToolConnectionState,
    message: String,
    auth_started: bool,
    browser_opened: bool,
    forward_port: Option<u16>,
}

impl SideOutcome {
    fn new(state: ToolConnectionState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
            auth_started: false,
            browser_opened: false,
            forward_port: None,
        }
    }

    fn merge_into(self, out: &mut ToolConnectResult, label: &str) {
        out.auth_started |= self.auth_started;
        out.browser_opened |= self.browser_opened;
        out.forward_port = out.forward_port.or(self.forward_port);
        out.messages.push(format!("{label}: {}", self.message));
    }
}

async fn connect_side(
    entry: &ToolEntry,
    target: &HarnessProbeTarget,
    state: &AppState,
    runtime: &ToolsRuntime,
) -> SideOutcome {
    use ToolConnectionState::{Connected, NeedsAttention, NotConnected};

    let Some(manifest) = probe_manifest(entry) else {
        return SideOutcome::new(
            Connected,
            "Remote MCP registered; sign-in happens in the client that uses it.",
        );
    };
    let probe = probe_harness(&manifest, target, state.runner()).await;
    if matches!(probe.binary, HarnessBinaryState::Missing) {
        let hint = if manifest.install_cmd.trim().is_empty() {
            format!("Install {} there, then retry.", manifest.binary)
        } else {
            format!("Install it there, then retry: {}", manifest.install_cmd)
        };
        return SideOutcome::new(
            NeedsAttention,
            format!("{} is not installed. {hint}", manifest.binary),
        );
    }
    if matches!(probe.auth, HarnessAuthState::Configured) {
        return SideOutcome::new(Connected, "Already signed in.");
    }
    let plan = match build_connect_plan(&manifest, target, &probe) {
        Ok(plan) => plan,
        Err(error) => return SideOutcome::new(NeedsAttention, error.message),
    };
    let Some(spec) = &plan.auth_spec else {
        return SideOutcome::new(
            Connected,
            "Installed. This tool needs no StackSpirit-managed sign-in.",
        );
    };

    let key = format!("{}:{}", entry.id, target.kind().as_str());
    if runtime.running(&key) {
        return SideOutcome::new(
            NeedsAttention,
            "A sign-in is already running; finish or close it, then retry.",
        );
    }
    let mut child = match spawn_spec(spec, true) {
        Ok(child) => child,
        Err(error) => return SideOutcome::new(NeedsAttention, error.message),
    };
    let mut outcome = SideOutcome::new(NotConnected, "");
    outcome.auth_started = true;
    let url = match (child.stdout.take(), child.stderr.take()) {
        (Some(stdout), Some(stderr)) => {
            let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
            tokio::spawn(drain_for_url(stdout, stderr, sender));
            tokio::time::timeout(URL_WAIT, receiver.recv())
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };

    let mut children = vec![child];
    // A remote sign-in whose URL redirects to a loopback callback needs that port
    // forwarded to this Mac; the port is read from the URL, never guessed.
    if let (
        HarnessProbeTarget::HomeVps {
            target: destination,
            options,
        },
        Some(url),
    ) = (target, url.as_deref())
        && let Some(port) = callback_port(url)
    {
        match loopback_forward_plan(destination, options, port) {
            Ok(forward) => match spawn_spec(&forward.spec, false) {
                Ok(mut forward_child) => match wait_for_forward(&mut forward_child, port).await {
                    Ok(()) => {
                        outcome.forward_port = Some(port);
                        children.push(forward_child);
                    }
                    Err(error) => {
                        outcome.state = NeedsAttention;
                        outcome.message = error.message;
                    }
                },
                Err(error) => {
                    outcome.state = NeedsAttention;
                    outcome.message = error.message;
                }
            },
            Err(error) => {
                outcome.state = NeedsAttention;
                outcome.message = error.message;
            }
        }
    }
    if outcome.state == NeedsAttention {
        return outcome; // `children` drops here and stops the sign-in.
    }
    if let Some(url) = &url {
        outcome.browser_opened = open_url(url);
    }
    outcome.message = if outcome.browser_opened {
        "Sign-in opened in your browser; finish it, then Check status.".to_owned()
    } else if url.is_some() {
        "Sign-in printed a browser URL but this Mac could not open it; finish it in the tool, \
         then Check status."
            .to_owned()
    } else {
        "Sign-in started but printed no browser URL yet; finish it in the tool, then Check status."
            .to_owned()
    };
    runtime.insert(key, children);
    outcome
}

fn spawn_spec(
    spec: &spirit_core::ssh::command::CommandSpec,
    capture: bool,
) -> CommandResult<Child> {
    let pipe = || {
        if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        }
    };
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(pipe())
        .stderr(pipe())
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
    .retryable())
}

/// Reads both streams, sends the first browser URL once, and keeps draining so a full pipe
/// can never block the sign-in. Output is never stored or returned.
async fn drain_for_url<R1, R2>(stdout: R1, stderr: R2, sender: tokio::sync::mpsc::Sender<String>)
where
    R1: AsyncRead + Unpin,
    R2: AsyncRead + Unpin,
{
    let mut stdout = BufReader::new(stdout).lines();
    let mut stderr = BufReader::new(stderr).lines();
    let (mut stdout_open, mut stderr_open, mut sent) = (true, true, false);
    while stdout_open || stderr_open {
        let line = tokio::select! {
            result = stdout.next_line(), if stdout_open => match result {
                Ok(Some(line)) => Some(line),
                _ => { stdout_open = false; None }
            },
            result = stderr.next_line(), if stderr_open => match result {
                Ok(Some(line)) => Some(line),
                _ => { stderr_open = false; None }
            },
        };
        if let Some(line) = line
            && !sent
            && let Some(url) = find_url(&line)
        {
            sent = true;
            let _ = sender.send(url).await;
        }
    }
}

fn find_url(line: &str) -> Option<String> {
    line.split_whitespace().find_map(|raw| {
        let token = raw.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '<' | '>' | ',' | ';'
            )
        });
        ((token.starts_with("https://") || token.starts_with("http://"))
            && token.len() > "https://".len())
        .then(|| {
            token
                .trim_end_matches(['.', ',', ';', ':', ')', ']', '}', '"', '\''])
                .to_owned()
        })
    })
}

/// The loopback port a sign-in URL redirects to (`redirect_uri=http://localhost:PORT/..`,
/// percent-encoded or not), if any.
fn callback_port(url: &str) -> Option<u16> {
    let query = url.split_once('?')?.1;
    let redirect = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("redirect_uri="))?;
    let decoded = redirect
        .replace("%3A", ":")
        .replace("%3a", ":")
        .replace("%2F", "/")
        .replace("%2f", "/");
    let rest = decoded.strip_prefix("http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = authority.rsplit_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return None;
    }
    port.parse::<u16>().ok().filter(|port| *port >= 1024)
}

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

// ---------------------------------------------------------------------------------------
// StackSpirit MCP install
// ---------------------------------------------------------------------------------------

fn home_dir() -> CommandResult<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| {
            SpiritError::new(SpiritErrorCode::Io, "could not resolve the home directory")
        })
}

fn client_config_path(client: McpClient) -> CommandResult<PathBuf> {
    let home = home_dir()?;
    Ok(match client {
        McpClient::ClaudeDesktop => {
            if cfg!(target_os = "macos") {
                home.join("Library/Application Support/Claude/claude_desktop_config.json")
            } else if cfg!(target_os = "windows") {
                std::env::var_os("APPDATA")
                    .map_or_else(|| home.join("AppData/Roaming"), PathBuf::from)
                    .join("Claude/claude_desktop_config.json")
            } else {
                home.join(".config/Claude/claude_desktop_config.json")
            }
        }
        McpClient::ClaudeCode => home.join(".claude.json"),
        McpClient::Antigravity => home.join(".gemini/antigravity/mcp_config.json"),
        McpClient::Cursor => home.join(".cursor/mcp.json"),
        McpClient::Opencode => home.join(".config/opencode/opencode.json"),
    })
}

/// The server entry written for a client. It never contains a secret: the local entry is
/// a bare command and the remote entry is a URL whose OAuth is handled by the client.
fn server_entry(client: McpClient, mode: McpInstallMode) -> Value {
    match (client, mode) {
        (McpClient::Opencode, McpInstallMode::Local) => {
            json!({"type": "local", "command": ["stackspirit", "mcp"], "enabled": true})
        }
        (McpClient::Opencode, McpInstallMode::Remote) => {
            json!({"type": "remote", "url": STACKSPIRIT_MCP_URL, "enabled": true})
        }
        (_, McpInstallMode::Local) => json!({"command": "stackspirit", "args": ["mcp"]}),
        // Claude Desktop's file only launches commands; `mcp-remote` bridges the URL.
        (McpClient::ClaudeDesktop, McpInstallMode::Remote) => {
            json!({"command": "npx", "args": ["-y", "mcp-remote", STACKSPIRIT_MCP_URL]})
        }
        (McpClient::ClaudeCode, McpInstallMode::Remote) => {
            json!({"type": "http", "url": STACKSPIRIT_MCP_URL})
        }
        (McpClient::Antigravity, McpInstallMode::Remote) => {
            json!({"serverUrl": STACKSPIRIT_MCP_URL})
        }
        (McpClient::Cursor, McpInstallMode::Remote) => json!({"url": STACKSPIRIT_MCP_URL}),
    }
}

/// Adds the `stackspirit` entry to the existing config text without touching anything
/// else. Returns `None` when an entry by that name already exists (left untouched).
/// Unparseable or unexpectedly shaped input is refused, never overwritten.
fn merge_server(
    existing: Option<&str>,
    client: McpClient,
    mode: McpInstallMode,
) -> CommandResult<Option<String>> {
    let mut root: Value = match existing.map(str::trim) {
        None | Some("") => Value::Object(Map::new()),
        Some(text) => serde_json::from_str(text).map_err(|_| {
            SpiritError::new(
                SpiritErrorCode::Refused,
                format!(
                    "the {} config is not plain JSON, so it was left untouched",
                    client.label()
                ),
            )
            .with_hint("Add the StackSpirit MCP entry by hand, or remove comments from the file.")
        })?,
    };
    let Value::Object(object) = &mut root else {
        return Err(SpiritError::new(
            SpiritErrorCode::Refused,
            format!(
                "the {} config is not a JSON object, so it was left untouched",
                client.label()
            ),
        ));
    };
    let servers = object
        .entry(client.container())
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(servers) = servers else {
        return Err(SpiritError::new(
            SpiritErrorCode::Refused,
            format!(
                "the {} MCP section has an unexpected shape, so it was left untouched",
                client.label()
            ),
        ));
    };
    if servers.contains_key(MCP_SERVER_NAME) {
        return Ok(None);
    }
    servers.insert(MCP_SERVER_NAME.to_owned(), server_entry(client, mode));
    let mut text = serde_json::to_string_pretty(&root).map_err(|_| {
        SpiritError::new(SpiritErrorCode::Io, "could not serialize the client config")
    })?;
    text.push('\n');
    Ok(Some(text))
}

fn install_mcp(
    path: &Path,
    client: McpClient,
    mode: McpInstallMode,
) -> CommandResult<McpInstallResult> {
    // Write through a symlink to its target so the link itself survives.
    let dest = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let existing = match std::fs::read(&dest) {
        Ok(bytes) => Some(String::from_utf8(bytes).map_err(|_| {
            SpiritError::new(
                SpiritErrorCode::Refused,
                format!(
                    "the {} config is not UTF-8, so it was left untouched",
                    client.label()
                ),
            )
        })?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(SpiritError::io("reading the client config", &error)),
    };
    let Some(text) = merge_server(existing.as_deref(), client, mode)? else {
        return Ok(McpInstallResult {
            client,
            mode,
            installed: false,
            message: format!(
                "{} already has a stackspirit entry; it was left untouched.",
                client.label()
            ),
        });
    };
    write_config_atomic(&dest, text.as_bytes())?;
    Ok(McpInstallResult {
        client,
        mode,
        installed: true,
        message: format!(
            "Added StackSpirit MCP to {}. Restart it to load the server.",
            client.label()
        ),
    })
}

fn write_config_atomic(dest: &Path, bytes: &[u8]) -> CommandResult<()> {
    use std::io::Write;

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| SpiritError::io("creating the client config directory", &e))?;
    }
    let name = dest
        .file_name()
        .map_or_else(|| "config".to_owned(), |n| n.to_string_lossy().into_owned());
    let tmp = dest.with_file_name(format!(".{name}.stackspirit.tmp"));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .map_err(|e| SpiritError::io("creating the client config", &e))?;
        if let Ok(meta) = std::fs::metadata(dest) {
            // Keep the owner's existing permissions.
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        file.write_all(bytes)
            .map_err(|e| SpiritError::io("writing the client config", &e))?;
        file.sync_all()
            .map_err(|e| SpiritError::io("syncing the client config", &e))?;
        std::fs::rename(&tmp, dest).map_err(|e| SpiritError::io("replacing the client config", &e))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(existing: Option<&str>, client: McpClient, mode: McpInstallMode) -> Value {
        let text = merge_server(existing, client, mode).unwrap().unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn merge_keeps_existing_entries_and_adds_ours() {
        let existing = r#"{"theme":"dark","mcpServers":{"other":{"command":"x"}}}"#;
        let value = merged(Some(existing), McpClient::Cursor, McpInstallMode::Local);
        assert_eq!(value["theme"], "dark");
        assert_eq!(value["mcpServers"]["other"]["command"], "x");
        assert_eq!(value["mcpServers"]["stackspirit"]["args"][0], "mcp");
    }

    #[test]
    fn merge_creates_the_container_for_an_empty_or_missing_file() {
        for existing in [None, Some(""), Some("  \n")] {
            let value = merged(existing, McpClient::Opencode, McpInstallMode::Remote);
            assert_eq!(value["mcp"]["stackspirit"]["url"], STACKSPIRIT_MCP_URL);
        }
    }

    #[test]
    fn merge_never_overwrites_an_existing_stackspirit_entry() {
        let existing = r#"{"mcpServers":{"stackspirit":{"command":"custom"}}}"#;
        assert!(
            merge_server(Some(existing), McpClient::ClaudeCode, McpInstallMode::Local)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn merge_refuses_unparseable_or_misshapen_files() {
        for existing in ["{ // comment\n}", "[]", r#"{"mcpServers":[]}"#] {
            let error =
                merge_server(Some(existing), McpClient::Cursor, McpInstallMode::Local).unwrap_err();
            assert_eq!(error.code, SpiritErrorCode::Refused);
        }
    }

    #[test]
    fn entries_hold_no_secret_material() {
        for client in [
            McpClient::ClaudeDesktop,
            McpClient::ClaudeCode,
            McpClient::Antigravity,
            McpClient::Cursor,
            McpClient::Opencode,
        ] {
            for mode in [McpInstallMode::Local, McpInstallMode::Remote] {
                let text = server_entry(client, mode).to_string().to_ascii_lowercase();
                for marker in ["token", "secret", "password", "bearer", "key="] {
                    assert!(!text.contains(marker), "{client:?} {mode:?} {marker}");
                }
            }
        }
    }

    #[test]
    fn install_writes_atomically_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("ss-tools-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested/mcp.json");
        let first = install_mcp(&path, McpClient::Cursor, McpInstallMode::Local).unwrap();
        assert!(first.installed);
        let second = install_mcp(&path, McpClient::Cursor, McpInstallMode::Remote).unwrap();
        assert!(!second.installed);
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["mcpServers"]["stackspirit"]["command"], "stackspirit");
        assert!(!dir.join("nested/.mcp.json.stackspirit.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn callback_port_reads_only_loopback_redirects() {
        assert_eq!(
            callback_port(
                "https://a.test/auth?x=1&redirect_uri=http%3A%2F%2Flocalhost%3A54545%2Fcb"
            ),
            Some(54545)
        );
        assert_eq!(
            callback_port("https://a.test/auth?redirect_uri=http://127.0.0.1:8123/cb"),
            Some(8123)
        );
        assert_eq!(
            callback_port("https://a.test/auth?redirect_uri=http://evil.test:9999/"),
            None
        );
        assert_eq!(
            callback_port("https://a.test/auth?redirect_uri=http://localhost:80/"),
            None
        );
        assert_eq!(callback_port("https://a.test/auth"), None);
    }

    #[test]
    fn finds_the_first_browser_url() {
        assert_eq!(
            find_url("Open: https://x.test/a?b=1)."),
            Some("https://x.test/a?b=1".to_owned())
        );
        assert_eq!(find_url("ftp://x.test"), None);
    }
}
