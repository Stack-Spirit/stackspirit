//! The Mac-side orchestrator host: materialized config, one app process and its surface.
//!
//! Spec: `docs/design/v0.4/local-orchestrator.md` §5.2, §5.6, §5.7 and §8.3, and
//! `docs/design/crates/stackspirit-agent.md`. A home `OrchestratorCommand` names an orchestrator,
//! its app and its project. The agent writes the private local copy below
//! `<state_dir>/orchestrators/<name>/`, starts the configured app command in its own process
//! group, waits for the app's mode-0600 `service.json` when the app is opencode, and asks the
//! caller to attach the paired surface before it reports `running`. The same private directory
//! holds the app-facing `AGENTS.md`, `opencode.json` and `orchestrator.json`; an opencode app
//! loads them through its private global config directory, never from the project checkout.
//!
//! The port, service password, pair link and absolute local paths are private configuration.
//! They are read when needed and never appear in a host state file, a result detail, an error
//! or a log line.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stackspirit_protocol::{
    EndpointAccess, NodeName, OrchestratorApp, OrchestratorAuth, OrchestratorCommand, OrchestratorEndpoint,
    OrchestratorError, OrchestratorLocation, OrchestratorNodeState, OrchestratorResult, ProjectName, SessionId,
    SurfaceId, Timestamp,
};

use crate::client::validate_surface_id;
use crate::config::{AgentConfig, ensure_private_dir};
use crate::error::AgentError;
use crate::socket::AGENT_SOCKET_FILE;

/// Directory below the agent state directory that holds every orchestrator.
pub const ORCHESTRATORS_DIR: &str = "orchestrators";
/// Materialized local configuration file name.
pub const ORCHESTRATOR_CONFIG_FILE: &str = "config.json";
/// Private host state and pid file name.
pub const ORCHESTRATOR_HOST_FILE: &str = "host.json";
/// Private hint file holding the last app-side session id seen by the bridge.
pub const ORCHESTRATOR_NATIVE_SESSION_FILE: &str = "native-session.json";
/// The app-facing standing instruction file name.
pub const ORCHESTRATOR_AGENTS_FILE: &str = "AGENTS.md";
/// The app-facing opencode MCP and instruction config file name.
pub const ORCHESTRATOR_OPENCODE_FILE: &str = "opencode.json";
/// The redacted app-facing record file name.
pub const ORCHESTRATOR_RECORD_FILE: &str = "orchestrator.json";
/// Environment variable that names opencode's global configuration directory.
///
/// opencode 2.0.28 resolves its global config directory from `OPENCODE_CONFIG_DIR` when it is
/// set, and otherwise from `$XDG_CONFIG_HOME/opencode`. Pointing it at the orchestrator directory
/// makes the app read `<orchestrator>/opencode.json` and `<orchestrator>/AGENTS.md` without any
/// copy in the project checkout.
pub const ORCHESTRATOR_CONFIG_DIR_ENV: &str = "OPENCODE_CONFIG_DIR";
/// Private XDG root for one managed opencode app.
pub const ORCHESTRATOR_XDG_DIR: &str = ".opencode";
/// Default time to wait for an opencode `service.json` before failing the start.
pub const ORCHESTRATOR_START_TIMEOUT: Duration = Duration::from_secs(20);
/// Time between two `service.json` probes.
pub const ORCHESTRATOR_POLL: Duration = Duration::from_millis(25);
/// How long a partially written or malformed `service.json` is retried before it is fatal.
const SERVICE_INVALID_GRACE: Duration = Duration::from_millis(750);
/// Time between SIGTERM and SIGKILL when a host is stopped.
pub const ORCHESTRATOR_STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a `chat` or `claude` app must stay alive after spawn before it is considered up.
const STARTUP_LIVENESS: Duration = Duration::from_millis(200);
/// Longest stdout line retained while waiting for an app's listening URL.
const STARTUP_LINE_MAX: usize = 4096;

/// The local-surface `AGENTS.md` template written for every orchestrator app.
///
/// It carries the rules from `docs/design/v0.4/local-orchestrator.md` §5.7: a local surface,
/// project-relative paths, a home that cannot see the Mac's local files, `session_resume` when
/// the tool is available, an explicit yes before public actions, no secret reads, and no tunnel
/// because the agent is the transport. It deliberately does not promise MCP tool calls: an
/// opencode 2.0.28 server can report `connected` without exposing its tools to the model.
pub const ORCHESTRATOR_LOCAL_INSTRUCTIONS: &str = r#"# StackSpirit local surface

You are on a local surface: an app on the owner's Mac, paired to one StackSpirit session on the home.
This file is your standing instruction, not a job brief.

## Paths

- Paths are project-relative. The project checkout is the working directory; write and report
  relative paths.
- The home cannot see the Mac's local files. Do not ask it to open a local path; send the bytes
  or a description through a StackSpirit tool instead.

## Working with the owner

- Call `session_resume` if the tool is available when you need the session capsule or the last
  turns. If it is not available, continue here and say which path you used.
- Ask before public actions. Push, publish, deploy or change repository visibility only after an
  explicit yes in the current turn: state the repository or remote, branch, files and expected
  effect, then wait.
- Never read a secret value, token, key or `.env` file. Refer to secrets by name only.

## Tunnels

- Do not open a tunnel. The agent is the transport between this surface and the home; tunnels
  are refused on a local surface and the home or phone cannot reach this Mac's loopback server.

## Tools

- Some opencode 2.0.28 builds report a configured MCP server as `connected` without exposing its
  tools to the model. Do not promise a StackSpirit tool call. If the tools are not visible, use the
  `stackspirit` CLI or the `stackspirit chat` fallback and tell the owner which path you used.

Do not edit this file; the agent writes it at every start and resume.
"#;

const PROJECT_PATHS_SECTION: &str = r#"## Paths

- Paths are project-relative. The project checkout is the working directory; write and report
  relative paths.
"#;

const NO_PROJECT_PATHS_SECTION: &str = r#"## Paths

- This orchestrator has no project checkout. Its working directory is a private StackSpirit
  directory that holds only this file and generated configuration, so do not expect repository
  files there and do not report that as a problem.
- You reach the home and its projects only through the StackSpirit MCP tools (or the
  `stackspirit` CLI when the tools are not visible). Ask the home for project state; do not
  guess paths.
"#;

/// Returns the app-facing `AGENTS.md` for an orchestrator, honest about whether a project
/// checkout is its working directory.
pub fn orchestrator_instructions(project: Option<&ProjectName>) -> String {
    match project {
        Some(_) => ORCHESTRATOR_LOCAL_INSTRUCTIONS.to_owned(),
        None => ORCHESTRATOR_LOCAL_INSTRUCTIONS.replacen(PROJECT_PATHS_SECTION, NO_PROJECT_PATHS_SECTION, 1),
    }
}

mod binding;
mod owner;
mod reap;
pub use binding::{NativeRehome, ORCHESTRATOR_REHOME_FILE, OrchestratorDoctor};
pub use reap::{
    AGENT_HOME_MARKER_ENV, MarkedProcess, ORCHESTRATOR_MARKER_ENV, OrphanApp, OrphanReason, ProcEntry, ProcMarkers,
    ProcessProbe, SystemProbe, ownership_provable, process_markers,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One app process a host may start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppCommand {
    /// App whose orchestrator uses this command.
    pub app: OrchestratorApp,
    /// Program name or absolute path. It is private configuration.
    pub program: String,
    /// Arguments passed unchanged to the program.
    pub args: Vec<String>,
}

/// The materialized local record of one orchestrator.
///
/// `command`, `args`, `working_dir` and `service_json` are local settings: the home command
/// supplies the app and project, and a previously written local file keeps the private
/// command, working directory and surface binding across a stop and resume.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorConfig {
    /// Orchestrator name; also the directory name.
    pub name: String,
    /// App the orchestrator runs.
    pub app: OrchestratorApp,
    /// Project the orchestrator is bound to, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectName>,
    /// Paired surface the app is attached as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Paired surface id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceId>,
    /// Local app program. Filled with the app default when the file is first materialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments for the local app program.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Private local working directory for the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Private path of the app's `service.json`, for opencode-style apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_json: Option<String>,
}

impl std::fmt::Debug for OrchestratorConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrchestratorConfig")
            .field("name", &self.name)
            .field("app", &self.app)
            .field("project", &self.project)
            .field("session", &self.session)
            .field("surface", &self.surface)
            .field("command", &self.command.as_ref().map(|_| "<command>"))
            .field("args", &self.args.len())
            .field("working_dir", &self.working_dir.as_ref().map(|_| "<path>"))
            .field("service_json", &self.service_json.as_ref().map(|_| "<path>"))
            .finish()
    }
}

/// The private pid and lifecycle file of one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestratorHostState {
    /// Orchestrator name.
    pub name: String,
    /// App the host runs.
    pub app: OrchestratorApp,
    /// Project binding, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectName>,
    /// Surface the host is attached as, when paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceId>,
    /// Session the surface mirrors, when paired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Process-group leader pid. `None` after the app exited or was stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Process group id of the app, so a group kill is possible. Equals `pid` for a host this
    /// agent spawned; absent in files written by older agents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<u32>,
    /// Lifecycle state as last observed locally.
    pub state: OrchestratorNodeState,
    /// When the host last started, in RFC 3339 form.
    pub started_at: Timestamp,
    /// Redacted local explanation, never a path, port or secret value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One paired surface an app host may attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceBinding {
    /// Surface id.
    pub surface: SurfaceId,
    /// Session the surface mirrors.
    pub session: SessionId,
}

/// The subset of `agent.json` the app record needs; nothing else is read or validated.
#[derive(Deserialize)]
struct AgentNodeRecord {
    node: NodeName,
}

/// The redacted app-facing record written as `orchestrator.json`.
///
/// It never carries the app command, a working directory, the service port or password, the
/// surface token, a pair link or any path outside the agent's state directory.
#[derive(Serialize)]
struct AppRecord {
    name: String,
    app: OrchestratorApp,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<ProjectName>,
    session: SessionId,
    surface: SurfaceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<NodeName>,
}

/// The attach and detach side effects the client owns.
///
/// The host never opens a second connection: the caller sends `SurfaceAttach` and
/// `SurfaceDetach` on the one existing agent connection.
pub trait SurfaceAttachment {
    /// Attaches `binding` to the home connection.
    fn attach(&mut self, binding: &SurfaceBinding) -> Result<(), OrchestratorError>;
    /// Detaches `binding` from the home connection.
    fn detach(&mut self, binding: &SurfaceBinding) -> Result<(), OrchestratorError>;
}

/// A host prepared by [`OrchestratorHost::prepare_start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHost {
    /// Request id from the home command.
    pub request_id: String,
    /// Orchestrator name.
    pub name: String,
    /// App the host runs.
    pub app: OrchestratorApp,
    /// Surface binding to attach, when the local pairing exists.
    pub binding: SurfaceBinding,
    /// Process-group leader pid.
    pub pid: u32,
    /// Local lifecycle state before the caller attaches.
    pub state: OrchestratorNodeState,
}

/// The outcome of the blocking half of a start or resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareOutcome {
    /// The host process exists; the caller must attach and finish the command.
    Ready(PreparedHost),
    /// The command failed; the typed result is ready to send.
    Failed(OrchestratorResult),
}

/// A live host found during reconnect reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveHost {
    /// Orchestrator name.
    pub name: String,
    /// Surface binding the caller must re-attach.
    pub binding: SurfaceBinding,
}

/// The local orchestrator host manager for one agent state directory.
#[derive(Clone)]
pub struct OrchestratorHost {
    pub(crate) state_dir: PathBuf,
    startup: Duration,
    stop_grace: Duration,
    command_override: Option<AppCommand>,
    /// Piped stdin handles for `chat` and `claude` hosts. Keeping the pipe open stops the
    /// interactive app from seeing immediate EOF; dropping it on stop closes the app's input.
    stdin_holds: Arc<Mutex<HashMap<String, ChildStdin>>>,
    /// Optional PATH used to resolve a default app program. Tests point it at a private
    /// directory so a fake `stackspirit` or `opencode` never touches the owner's real binaries.
    path_lookup: Option<PathBuf>,
    app_home: Option<PathBuf>,
    /// Reads the process table for marker identity; tests inject a fake.
    probe: Arc<dyn ProcessProbe>,
    /// Session-log notes (orchestrator name, text) waiting for the bridge to queue them.
    pending_notes: Arc<Mutex<Vec<(String, String)>>>,
}

impl OrchestratorHost {
    /// Builds a host manager below `state_dir`.
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            startup: ORCHESTRATOR_START_TIMEOUT,
            stop_grace: ORCHESTRATOR_STOP_GRACE,
            command_override: None,
            stdin_holds: Arc::new(Mutex::new(HashMap::new())),
            path_lookup: None,
            app_home: None,
            probe: Arc::new(SystemProbe),
            pending_notes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Replaces the process-table reader (a fake env-marker reader in tests).
    pub fn with_process_probe(mut self, probe: Arc<dyn ProcessProbe>) -> Self {
        self.probe = probe;
        self
    }

    /// Takes the session-log notes recorded for `name` (duplicate-app cleanup).
    pub fn take_pending_notes(&self, name: &str) -> Vec<String> {
        let mut notes = self
            .pending_notes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mine, rest): (Vec<_>, Vec<_>) = notes.drain(..).partition(|(owner, _)| owner == name);
        *notes = rest;
        mine.into_iter().map(|(_, text)| text).collect()
    }

    /// Overrides how long a start waits for the app's `service.json`.
    pub fn with_startup(mut self, startup: Duration) -> Self {
        self.startup = startup;
        self
    }

    /// Overrides how long a stop waits after SIGTERM before SIGKILL.
    pub fn with_stop_grace(mut self, grace: Duration) -> Self {
        self.stop_grace = grace;
        self
    }

    /// Uses an explicit app command instead of the built-in default for `app`.
    ///
    /// This is the injectable seam for tests and for an owner who keeps the app outside
    /// `PATH`. The command is persisted in the private local config.
    pub fn with_app_command(mut self, app: OrchestratorApp, program: impl Into<String>, args: Vec<String>) -> Self {
        self.command_override = Some(AppCommand {
            app,
            program: program.into(),
            args,
        });
        self
    }

    /// Overrides the home directory searched for per-user app installs in the capability
    /// pre-check (default: `$HOME` plus the system app directories), so a test is independent of the developer's machine.
    pub fn with_app_home(mut self, dir: impl Into<PathBuf>) -> Self {
        self.app_home = Some(dir.into());
        self
    }

    /// Resolves a default app program against `dir` instead of the process `PATH`.
    ///
    /// The app is also spawned with this `PATH`, so a test can place a fake `stackspirit` or
    /// `opencode` script in a private directory and never start the owner's real binary.
    pub fn with_path_lookup(mut self, dir: impl Into<PathBuf>) -> Self {
        self.path_lookup = Some(dir.into());
        self
    }

    /// Returns `state_dir/orchestrators`.
    pub fn root(state_dir: &Path) -> PathBuf {
        state_dir.join(ORCHESTRATORS_DIR)
    }

    /// Returns one orchestrator directory, after validating `name`.
    pub fn dir(state_dir: &Path, name: &str) -> Result<PathBuf, OrchestratorError> {
        validate_name(name)?;
        Ok(Self::root(state_dir).join(name))
    }

    /// Returns one orchestrator's private config path.
    pub fn config_path(state_dir: &Path, name: &str) -> Result<PathBuf, OrchestratorError> {
        Ok(Self::dir(state_dir, name)?.join(ORCHESTRATOR_CONFIG_FILE))
    }

    /// Returns one orchestrator's private host/pid path.
    pub fn host_path(state_dir: &Path, name: &str) -> Result<PathBuf, OrchestratorError> {
        Ok(Self::dir(state_dir, name)?.join(ORCHESTRATOR_HOST_FILE))
    }

    /// Returns one orchestrator's private native-session hint path.
    pub fn native_session_path(state_dir: &Path, name: &str) -> Result<PathBuf, OrchestratorError> {
        Ok(Self::dir(state_dir, name)?.join(ORCHESTRATOR_NATIVE_SESSION_FILE))
    }

    /// Reads one materialized config, tightening a file left wider than 0600.
    pub fn config(&self, name: &str) -> Result<Option<OrchestratorConfig>, OrchestratorError> {
        let path = Self::config_path(&self.state_dir, name)?;
        match fs::read(&path) {
            Ok(bytes) => {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                let config: OrchestratorConfig = serde_json::from_slice(&bytes)
                    .map_err(|_| config_error("the local orchestrator config is not valid JSON"))?;
                if config.name != name {
                    return Err(config_error("the local orchestrator config names another orchestrator"));
                }
                Ok(Some(config))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(config_error("the local orchestrator config could not be read")),
        }
    }

    /// Reads one host state/pid file.
    pub fn state(&self, name: &str) -> Result<Option<OrchestratorHostState>, OrchestratorError> {
        read_host_state(&Self::host_path(&self.state_dir, name)?)
    }

    /// Returns the recorded host when its process-group leader is still alive.
    ///
    /// A state file whose pid is gone is stale; a caller that must decide between an
    /// idempotent duplicate and a move never treats it as a live host.
    pub fn live_state(&self, name: &str) -> Result<Option<OrchestratorHostState>, OrchestratorError> {
        Ok(self.state(name)?.filter(|state| state.pid.is_some_and(process_alive)))
    }

    /// Returns the local discovery document for one orchestrator.
    ///
    /// The base fields come from `config.json` and the recorded host state. The live
    /// loopback `url` and `auth` come from the 0600 app service file named by
    /// `service_json`; a stopped host, an app without a loopback endpoint (Claude or chat),
    /// or a missing service file leaves them `None` rather than guessing. An unknown name
    /// is a typed `not_found`; every error names the failure class and never a path, port,
    /// password, token or pair link.
    pub fn endpoint(&self, name: &str) -> Result<OrchestratorEndpoint, OrchestratorError> {
        let mut endpoint = self.endpoint_local(name)?;
        self.report_home_owner(name, &mut endpoint);
        Ok(endpoint)
    }

    /// The endpoint document without the home owner: everything the node can know alone.
    pub(crate) fn endpoint_local(&self, name: &str) -> Result<OrchestratorEndpoint, OrchestratorError> {
        validate_name(name)?;
        let config = self
            .config(name)
            .map_err(|error| endpoint_error(name, error))?
            .ok_or_else(|| {
                OrchestratorError::new(
                    "not_found",
                    format!("there is no local record for orchestrator {name}"),
                    false,
                )
            })?;
        let recorded = self.state(name).map_err(|error| endpoint_error(name, error))?;
        let live = recorded.as_ref().filter(|state| state.pid.is_some_and(process_alive));
        let state = match (live, recorded.as_ref()) {
            (Some(live), _) => live.state,
            (None, Some(recorded)) if recorded.state == OrchestratorNodeState::Failed => OrchestratorNodeState::Failed,
            _ => OrchestratorNodeState::Stopped,
        };
        let session = live
            .and_then(|live| live.session.clone())
            .or_else(|| config.session.clone())
            .ok_or_else(|| endpoint_error(name, config_error("the local orchestrator has no paired session")))?;
        let mut endpoint = OrchestratorEndpoint {
            name: name.to_owned(),
            app: config.app,
            session_id: session,
            location: OrchestratorLocation::Node,
            node: self.node_name(),
            state,
            url: None,
            native_session_id: None,
            auth: None,
            // Filled by `endpoint` from the home, over the agent connection.
            owner: None,
            access: EndpointAccess::ReadOnly,
        };
        if live.is_none() || config.app != OrchestratorApp::Opencode {
            return Ok(endpoint);
        }
        if let Some(service_json) = config.service_json.as_deref()
            && let Some(service) =
                read_service_endpoint(Path::new(service_json)).map_err(|error| endpoint_error(name, error))?
        {
            endpoint.url = Some(service.url);
            endpoint.native_session_id = service.native_session_id.filter(|id| !id.trim().is_empty());
            endpoint.auth = Some(service.auth);
        }
        // Probe an authenticated path with the service credential: a healthy app is
        // `running` whatever an earlier note said; only an HTTP failure answered to the
        // credential degrades it. An unreachable port proves nothing and changes nothing.
        if matches!(
            endpoint.state,
            OrchestratorNodeState::Running | OrchestratorNodeState::Degraded
        ) && let Some((port, header)) = self.loopback_access(&config)
        {
            match crate::session_discovery::probe_health(port, &header) {
                crate::session_discovery::Probe::Healthy => endpoint.state = OrchestratorNodeState::Running,
                crate::session_discovery::Probe::Failed => endpoint.state = OrchestratorNodeState::Degraded,
                crate::session_discovery::Probe::Unknown => {}
            }
        }
        // The app's own service file wins when it names a session. Otherwise the bridge's
        // last observed app-side id is the only honest value; when neither exists the field
        // stays null rather than guessing the newest app session.
        if endpoint.native_session_id.is_none() {
            endpoint.native_session_id =
                read_native_session_id(&self.state_dir, name).map_err(|error| endpoint_error(name, error))?;
        }
        // A project orchestrator never reports a session recorded outside its checkout. When
        // the live server's list cannot be read nothing is known, so the id is kept.
        let checkout = config
            .project
            .as_ref()
            .and_then(|_| config.working_dir.as_deref().map(PathBuf::from));
        if let (Some(id), Some(checkout), Some((port, header))) = (
            endpoint.native_session_id.clone(),
            checkout.as_deref(),
            self.loopback_access(&config),
        ) && matches!(
            crate::session_discovery::session_directory(port, Some(&header), &id),
            Ok(found) if !found.as_deref().is_some_and(|dir| crate::session_discovery::directory_matches(dir, checkout))
        ) {
            endpoint.native_session_id = None;
        }
        // `opencode serve` keeps its history across agent restarts, but a start clears the
        // hint. Ask the live loopback server for its latest session before reporting null.
        if endpoint.native_session_id.is_none()
            && let (Some(url), Some(auth)) = (endpoint.url.as_deref(), endpoint.auth.as_ref())
            && let Some(port) = url_port(url).filter(|_| is_loopback_url(url))
        {
            let header = format!(
                "Basic {}",
                crate::bridge::base64_encode(format!("{}:{}", auth.username, auth.password).as_bytes())
            );
            let found = match checkout.as_deref() {
                Some(checkout) => crate::session_discovery::discover_native_session_in(port, Some(&header), checkout)
                    .ok()
                    .flatten(),
                None => crate::session_discovery::discover_native_session(port, Some(&header)),
            };
            if let Some(found) = found {
                if let Ok(path) = OrchestratorHost::native_session_path(&self.state_dir, name) {
                    let _ = write_native_session_file(&path, &found);
                }
                endpoint.native_session_id = Some(found);
            }
        }
        Ok(endpoint)
    }

    /// Returns the binding the next start or resume would use, without changing the config.
    ///
    /// The pairing file written when the surface was paired is the home-issued authority:
    /// when the local config names a surface that is still paired, it is used and its
    /// `surfaces/<id>/session` value wins over a stale `config.session`. Without a usable
    /// recorded surface the paired surfaces are narrowed by the orchestrator's app; a single
    /// remaining candidate is used, none is `None` (a start reports `surface_missing`), and
    /// several are a typed `surface_ambiguous` error that lists them and the
    /// `agent orchestrator set-surface` fix. No `SessionId` is ever minted locally.
    pub fn resolve_current_binding(&self, name: &str) -> Result<Option<SurfaceBinding>, OrchestratorError> {
        validate_name(name)?;
        let config = self.config(name)?;
        if let Some(surface) = config.as_ref().and_then(|config| config.surface.as_ref()) {
            validate_surface_id(surface).map_err(|_| config_error("the configured surface id is not a ULID"))?;
            if let Some(binding) = pairing_binding(&self.state_dir, surface)? {
                return Ok(Some(binding));
            }
        }
        let session = config.as_ref().and_then(|config| config.session.clone());
        let app = config.as_ref().map(|config| config.app);
        unrecorded_pairing(&self.state_dir, name, app, session.as_ref())
    }

    /// Records `surface` as the surface of orchestrator `name`.
    ///
    /// The surface must be paired and active on this node. Only the local config changes: no
    /// app is started or stopped, and a running host keeps its current attachment until the
    /// next resume.
    pub fn set_surface(&self, name: &str, surface: &SurfaceId) -> Result<SurfaceBinding, OrchestratorError> {
        validate_name(name)?;
        validate_surface_id(surface).map_err(|_| import_error("invalid_surface", "the surface id is not a ULID"))?;
        let Some(mut config) = self.config(name)? else {
            return Err(OrchestratorError::new(
                "not_found",
                format!("no local orchestrator named {name}"),
                false,
            ));
        };
        let Some(binding) = pairing_binding(&self.state_dir, surface)? else {
            return Err(import_error(
                "surface_not_paired",
                "that surface is not paired on this node; pair it first",
            ));
        };
        config.surface = Some(binding.surface.clone());
        config.session = Some(binding.session.clone());
        self.write_config(&config)?;
        Ok(binding)
    }

    /// Prepares a `Start` or `Resume` without attaching the surface.
    ///
    /// The method may block while the app writes its `service.json`; the client runs it on a
    /// worker thread so heartbeats, runs and tool calls keep flowing. `project_root` is the
    /// local checkout for `Start.project`; `Resume` uses the persisted working directory.
    pub fn prepare_start(&self, command: &OrchestratorCommand, project_root: Option<&Path>) -> PrepareOutcome {
        let request_id = command.request_id().to_owned();
        let name = command.name().to_owned();
        if let Err(error) = validate_name(&name) {
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }

        let config = match command {
            OrchestratorCommand::Start { app, project, .. } => {
                match self.materialize_config(&name, *app, project.as_ref(), project_root) {
                    Ok(config) => config,
                    Err(error) => {
                        return PrepareOutcome::Failed(failed_result(
                            &request_id,
                            OrchestratorNodeState::Failed,
                            error,
                        ));
                    }
                }
            }
            OrchestratorCommand::Resume { .. } => match self.config(&name) {
                // A config written by a move holds only the portable fields. Fill any
                // missing launch field exactly as `Start` does, keeping the recorded
                // session, surface, project and app. `project_not_mapped` surfaces here
                // instead of an opaque `spawn_failed`. `write_config` below persists it.
                Ok(Some(config)) if config_needs_materializing(&config) => {
                    let root = if config.working_dir.is_none() || config.project.is_some() {
                        project_root
                    } else {
                        None
                    };
                    match self.materialize_config(&name, config.app, config.project.as_ref(), root) {
                        Ok(config) => config,
                        Err(error) => {
                            return PrepareOutcome::Failed(failed_result(
                                &request_id,
                                OrchestratorNodeState::Failed,
                                error,
                            ));
                        }
                    }
                }
                Ok(Some(mut config)) => {
                    // The node path map is the authority for a project's checkout: a resumed
                    // (or moved) orchestrator always runs in it, never in a stale directory.
                    if config.project.is_some()
                        && let Some(root) = project_root
                    {
                        config.working_dir = Some(root.display().to_string());
                    }
                    config
                }
                Ok(None) => {
                    return PrepareOutcome::Failed(failed_result(
                        &request_id,
                        OrchestratorNodeState::Failed,
                        OrchestratorError::new("not_found", "there is no local record for this orchestrator", false),
                    ));
                }
                Err(error) => {
                    return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
                }
            },
            OrchestratorCommand::Stop { .. } => {
                return PrepareOutcome::Failed(failed_result(
                    &request_id,
                    OrchestratorNodeState::Failed,
                    OrchestratorError::new("invalid_command", "stop is not a start command", false),
                ));
            }
        };

        // A live process is the authority: a duplicate Start/Resume reports the existing
        // host instead of spawning a second one.
        match self.state(&name) {
            Ok(Some(state)) if state.pid.is_some_and(process_alive) => {
                // The running host's own record is the authority for a duplicate; the
                // config may already name a newer pairing that a move will apply.
                let binding = match binding_from(
                    state.session.clone().or(config.session.clone()),
                    state.surface.clone().or(config.surface.clone()),
                ) {
                    Ok(binding) => binding,
                    Err(error) => {
                        return PrepareOutcome::Failed(failed_result(
                            &request_id,
                            OrchestratorNodeState::Degraded,
                            error,
                        ));
                    }
                };
                return PrepareOutcome::Ready(PreparedHost {
                    request_id,
                    name,
                    app: config.app,
                    binding,
                    // invariant: the guard above proved `pid` is `Some`.
                    pid: state.pid.unwrap_or_default(),
                    state: state.state,
                });
            }
            Ok(Some(_)) => {
                self.release_stdin(&name);
                remove_host_state(&self.state_dir, &name);
            }
            Ok(None) => {}
            Err(error) => {
                return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
            }
        }

        // A lost or replaced `host.json` can leave a previous app of this name running; kill it
        // before spawning so a resume never doubles the process.
        self.reap_marked(&name);
        let mut config = config;
        if let Err(error) = self.check_default_capability(&config) {
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }
        let binding = match resolve_binding(&self.state_dir, &mut config) {
            Ok(binding) => binding,
            Err(error) => {
                return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
            }
        };
        // `stackspirit chat --agent` needs the session id it mirrors. An older local config may
        // have been written before the argument existed, so the resolved binding supplies
        // it again on every start.
        if self.uses_default_chat_command(&config) {
            config.args = vec!["chat".to_owned(), "--agent".to_owned(), binding.session.to_string()];
        }
        if let Err(error) = self.write_config(&config) {
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }
        // The surface binding is resolved before the process starts, so the app can read its
        // MCP config and standing instruction from its first request.
        if let Err(error) = self.write_app_files(&config, &binding) {
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }
        let program = config.command.clone().unwrap_or_default();
        let args = config.args.clone();
        let working_dir = PathBuf::from(config.working_dir.clone().unwrap_or_default());
        let service_json = config.service_json.as_ref().map(PathBuf::from);
        // A stopped app leaves its old service.json behind. Remove it so the start waits
        // for the new process rather than reading the previous run's file.
        if let Some(path) = service_json.as_deref() {
            let _ = fs::remove_file(path);
        }
        let startup = self.startup;
        let state_dir = self.state_dir.clone();
        let name = name.clone();
        let capture_output = config.app == OrchestratorApp::Opencode || service_json.is_some();

        // A fresh app process creates a fresh app-side session; an id left from a previous
        // run must never be reported for it.
        clear_native_session(&state_dir, &name);
        self.release_stdin(&name);
        let spawned = match spawn_app(
            &program,
            &args,
            &working_dir,
            &state_dir,
            &name,
            config.app,
            capture_output,
            self.path_lookup.as_deref(),
        ) {
            Ok(spawned) => spawned,
            Err(error) => {
                return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
            }
        };
        let SpawnedApp {
            mut child,
            startup: mut capture,
        } = spawned;
        let pid = child.id();
        // `chat` and `claude` are interactive: a missing binary or an immediate exit is a
        // failed start, not a host that silently reports `Starting` and then disappears.
        if matches!(config.app, OrchestratorApp::Chat | OrchestratorApp::ClaudeCode)
            && let Err(error) = wait_for_initial_liveness(&mut child, config.app, STARTUP_LIVENESS)
        {
            stop_process(pid, Duration::from_millis(0));
            let _ = child.wait();
            remove_host_state(&state_dir, &name);
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }
        let started_at = Timestamp::now();
        let starting = OrchestratorHostState {
            name: name.clone(),
            app: config.app,
            project: config.project.clone(),
            surface: Some(binding.surface.clone()),
            session: Some(binding.session.clone()),
            pid: Some(pid),
            pgid: Some(pid),
            state: OrchestratorNodeState::Starting,
            started_at,
            detail: None,
        };
        if let Err(error) = write_host_state(&state_dir, &starting) {
            stop_process(pid, Duration::from_millis(0));
            let _ = child.wait();
            return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
        }

        if config.app == OrchestratorApp::Opencode || service_json.is_some() {
            let Some(service_json) = service_json.as_deref() else {
                stop_process(pid, Duration::from_millis(0));
                let _ = child.wait();
                remove_host_state(&state_dir, &name);
                return PrepareOutcome::Failed(failed_result(
                    &request_id,
                    OrchestratorNodeState::Failed,
                    config_error("the opencode host has no local service.json path"),
                ));
            };
            if let Err(error) = wait_for_service(service_json, &mut child, startup, capture.as_ref()) {
                stop_process(pid, Duration::from_millis(0));
                let _ = child.wait();
                remove_host_state(&state_dir, &name);
                return PrepareOutcome::Failed(failed_result(&request_id, OrchestratorNodeState::Failed, error));
            }
        }
        // The app may have printed its readiness before this point; keep the pipe reader
        // draining but stop parsing now that startup is over.
        drop(capture.take());
        self.hold_stdin(&name, child.stdin.take());
        // A project orchestrator's app session must live in the project checkout. Best effort:
        // an unreadable session list never fails a start; the doctor reports it.
        let _ = self.bind_native_session(&name);

        // Reap the child so a crashed app does not leave a zombie; the pid file and the
        // process-group signal are the authorities after this point.
        let _ = thread::Builder::new()
            .name(format!("stackspirit-orchestrator-reaper-{pid}"))
            .spawn(move || {
                let _ = child.wait();
            });

        PrepareOutcome::Ready(PreparedHost {
            request_id,
            name,
            app: config.app,
            binding,
            pid,
            state: OrchestratorNodeState::Starting,
        })
    }

    /// Attaches a prepared host and writes its `running` state.
    ///
    /// A duplicate command for an already-running host attaches only when the host was
    /// `degraded`; a fresh start attaches once. A failed attach stops a fresh process and
    /// leaves no partial host behind.
    pub fn finish_start(&self, outcome: PrepareOutcome, link: &mut dyn SurfaceAttachment) -> OrchestratorResult {
        let prepared = match outcome {
            PrepareOutcome::Failed(result) => return result,
            PrepareOutcome::Ready(prepared) => prepared,
        };
        let already_attached = prepared.state == OrchestratorNodeState::Running;
        if !already_attached && let Err(error) = link.attach(&prepared.binding) {
            return self.fail_prepared(&prepared, error);
        }
        // Refresh once the surface is bound: a resumed host whose binding changed now carries
        // the new surface id in opencode.json and orchestrator.json.
        if !already_attached && let Err(error) = self.refresh_app_files(&prepared.name, &prepared.binding) {
            return self.fail_prepared(&prepared, error);
        }
        if let Err(error) = self.set_state(&prepared.name, OrchestratorNodeState::Running, None) {
            self.abort(&prepared.name);
            return failed_result(&prepared.request_id, OrchestratorNodeState::Failed, error);
        }
        let mut result = OrchestratorResult::accepted(&prepared.request_id, OrchestratorNodeState::Running);
        result.detail = Some(if already_attached {
            format!("{} host is already running", app_name(prepared.app))
        } else {
            format!("{} host is running", app_name(prepared.app))
        });
        result
    }

    /// Starts or resumes one host and attaches it in one call.
    pub fn start(
        &self,
        command: &OrchestratorCommand,
        project_root: Option<&Path>,
        link: &mut dyn SurfaceAttachment,
    ) -> OrchestratorResult {
        let outcome = self.prepare_start(command, project_root);
        self.finish_start(outcome, link)
    }

    /// Stops only the named host and detaches its surface.
    ///
    /// The process is signalled as a group (TERM, then a bounded KILL); the agent and every
    /// other orchestrator are untouched. The config stays for a later resume.
    pub fn stop(&self, command: &OrchestratorCommand, link: &mut dyn SurfaceAttachment) -> OrchestratorResult {
        let request_id = command.request_id().to_owned();
        let name = command.name().to_owned();
        if let Err(error) = validate_name(&name) {
            return failed_result(&request_id, OrchestratorNodeState::Failed, error);
        }
        let state = match self.state(&name) {
            Ok(Some(state)) => state,
            Ok(None) => {
                // A crash can leave the hint without `host.json`; an explicit stop still
                // clears it so a later start cannot report the old app session.
                clear_native_session(&self.state_dir, &name);
                // No claim does not mean no process: a lost `host.json` can hide a live app.
                self.reap_marked(&name);
                let mut result = OrchestratorResult::accepted(&request_id, OrchestratorNodeState::Stopped);
                result.detail = Some("the host was not running".to_owned());
                return result;
            }
            Err(error) => return failed_result(&request_id, OrchestratorNodeState::Failed, error),
        };
        let binding = state
            .surface
            .clone()
            .zip(state.session.clone())
            .map(|(surface, session)| SurfaceBinding { surface, session });
        let mut detach_failed = false;
        if let Some(binding) = binding.as_ref()
            && link.detach(binding).is_err()
        {
            detach_failed = true;
        }
        if let Some(pid) = state.pid
            && process_alive(pid)
        {
            stop_process(pid, self.stop_grace);
            if process_alive(pid) {
                return failed_result(
                    &request_id,
                    OrchestratorNodeState::Failed,
                    OrchestratorError::new("stop_failed", "the app host did not stop after SIGKILL", true),
                );
            }
        }
        // Sweep any other process carrying this orchestrator's marker (a second group left by
        // a crash or a duplicate resume), then confirm none is left.
        self.reap_marked(&name);
        if self.scan_marked().iter().any(|process| process.name == name) {
            return failed_result(
                &request_id,
                OrchestratorNodeState::Failed,
                OrchestratorError::new("stop_failed", "a marked app process did not stop after SIGKILL", true),
            );
        }
        self.release_stdin(&name);
        remove_host_state(&self.state_dir, &name);
        let mut result = OrchestratorResult::accepted(&request_id, OrchestratorNodeState::Stopped);
        result.detail = Some(if detach_failed {
            "the host stopped; the home detach frame could not be sent".to_owned()
        } else {
            "the host stopped".to_owned()
        });
        result
    }

    /// Marks every live host `degraded` after the home connection is lost.
    ///
    /// The app process keeps running; a reconnect re-attaches it without spawning another.
    pub fn mark_degraded(&self) -> Result<(), OrchestratorError> {
        for state in self.states()? {
            if !state.state.is_live() {
                continue;
            }
            let detail = match state.pid {
                Some(pid) if process_alive(pid) => {
                    "the home connection was lost; the app host keeps running".to_owned()
                }
                _ => "the app host exited while the home was disconnected".to_owned(),
            };
            let next = match state.pid {
                Some(pid) if process_alive(pid) => OrchestratorNodeState::Degraded,
                _ => OrchestratorNodeState::Failed,
            };
            self.set_state(&state.name, next, Some(detail))?;
        }
        Ok(())
    }

    /// Marks every live host `degraded` when its surface lease is lost.
    ///
    /// The app process keeps running; the host stops writing through this connection until
    /// a later `Resume` or reconnect re-attaches it.
    pub fn mark_lease_lost(&self) -> Result<(), OrchestratorError> {
        for state in self.states()? {
            if !state.state.is_live() {
                continue;
            }
            self.set_state(
                &state.name,
                OrchestratorNodeState::Degraded,
                Some("the surface lease was lost; the app host is degraded".to_owned()),
            )?;
        }
        Ok(())
    }

    /// Stops only the host attached as `surface` after that surface was revoked.
    pub fn stop_surface(&self, surface: &SurfaceId) {
        let Ok(states) = self.states() else {
            return;
        };
        for state in states {
            if state.surface.as_ref() != Some(surface) {
                continue;
            }
            if let Some(pid) = state.pid
                && process_alive(pid)
            {
                stop_process(pid, self.stop_grace);
            }
            self.reap_marked(&state.name);
            self.release_stdin(&state.name);
            remove_host_state(&self.state_dir, &state.name);
        }
    }

    /// Returns the live hosts a reconnect must re-attach.
    pub fn reconcile(&self) -> Result<Vec<LiveHost>, OrchestratorError> {
        let mut live = Vec::new();
        for state in self.states()? {
            let Some(pid) = state.pid else { continue };
            if !process_alive(pid) {
                let _ = self.set_state(
                    &state.name,
                    OrchestratorNodeState::Failed,
                    Some("the app host exited".to_owned()),
                );
                continue;
            }
            let (Some(surface), Some(session)) = (state.surface.clone(), state.session.clone()) else {
                continue;
            };
            live.push(LiveHost {
                name: state.name.clone(),
                binding: SurfaceBinding { surface, session },
            });
        }
        Ok(live)
    }

    /// Records that one reconciled host is attached again.
    pub fn mark_running(&self, name: &str) -> Result<(), OrchestratorError> {
        self.set_state(name, OrchestratorNodeState::Running, None)
    }

    /// Leaves every app host running when the agent exits.
    ///
    /// Orchestrators are surfaces, not runs: an agent restart, a binary upgrade or a short
    /// disconnect must not stop them. Nothing is signalled and no state file is removed; the
    /// next agent start adopts what is still alive ([`OrchestratorHost::adopt_live`]).
    pub fn release_all(&self) {}

    /// Adopts the app hosts a previous agent left running, at agent startup.
    ///
    /// A host whose recorded pid is alive and whose process carries this orchestrator's and
    /// this home's environment markers is kept: its record is refreshed and it is reported
    /// `running`. A live-looking host with no such process is marked `stopped` honestly (the
    /// normal resume path starts it; nothing is resumed silently). Nothing is killed here.
    /// Returns the names that were adopted.
    pub fn adopt_live(&self) -> Vec<String> {
        let Ok(states) = self.states() else {
            return Vec::new();
        };
        let marked = self.scan_marked();
        let mut adopted = Vec::new();
        for state in states {
            if !state.state.is_live() {
                continue;
            }
            let by_pid = state.pid.filter(|pid| process_alive(*pid)).and_then(|pid| {
                marked.iter().find(|process| {
                    process.name == state.name
                        && (process.pid == pid || state.pgid.is_some_and(|pgid| pgid == process.pgid))
                })
            });
            // A recorded pid that is gone may still be the app on its recorded port.
            let found = by_pid.or_else(|| self.find_by_port(&state.name, &marked));
            if let Some(process) = found {
                let mut record = state.clone();
                record.pid = Some(process.pid);
                record.pgid = Some(process.pgid);
                record.state = OrchestratorNodeState::Running;
                record.detail = Some("adopted after an agent restart; the app host kept running".to_owned());
                if write_host_state(&self.state_dir, &record).is_ok() {
                    adopted.push(state.name.clone());
                    self.remove_duplicates(&state.name, process.pgid, &marked);
                }
            } else {
                let _ = self.set_state(
                    &state.name,
                    OrchestratorNodeState::Stopped,
                    Some("the app host was not running after an agent restart; resume it".to_owned()),
                );
            }
        }
        adopted
    }

    /// Stops every host this agent started.
    ///
    /// `clean` removes the orchestrator directories (node revoke); otherwise the private
    /// config stays so a later `Resume` can start the app again (agent exit).
    pub fn stop_all(&self, clean: bool) {
        self.stdin_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let Ok(entries) = fs::read_dir(Self::root(&self.state_dir)) else {
            return;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(name) = dir.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if validate_name(name).is_err() {
                continue;
            }
            if let Ok(Some(state)) = self.state(name)
                && let Some(pid) = state.pid
                && process_alive(pid)
            {
                stop_process(pid, self.stop_grace);
            }
            self.reap_marked(name);
            if clean {
                let _ = fs::remove_dir_all(&dir);
            } else {
                remove_host_state(&self.state_dir, name);
            }
        }
        // Anything still carrying this home's marker (a directory already gone) leaves with it.
        self.reap_all_marked();
    }

    /// Stops and removes every host after the node credential is revoked.
    pub fn revoke(&self) {
        self.stop_all(true);
    }

    fn materialize_config(
        &self,
        name: &str,
        app: OrchestratorApp,
        project: Option<&ProjectName>,
        project_root: Option<&Path>,
    ) -> Result<OrchestratorConfig, OrchestratorError> {
        let dir = Self::dir(&self.state_dir, name)?;
        ensure_private_dir(&dir).map_err(|_| config_error("the orchestrator directory could not be created"))?;
        let mut config = self.config(name)?.unwrap_or_else(|| OrchestratorConfig {
            name: name.to_owned(),
            app,
            project: project.cloned(),
            session: None,
            surface: None,
            command: None,
            args: Vec::new(),
            working_dir: None,
            service_json: None,
        });
        config.app = app;
        config.project = project.cloned();
        if config.command.is_none() {
            let (program, args) = self.default_command(app);
            config.command = Some(program);
            config.args = args;
        }
        if let Some(root) = project_root {
            config.working_dir = Some(root.display().to_string());
        }
        if config.working_dir.is_none() {
            if project.is_some() {
                return Err(import_error(
                    "project_not_mapped",
                    "the project has no local checkout on this node",
                ));
            }
            std::fs::create_dir_all(&dir)
                .map_err(|err| config_error(&format!("failed to create orchestrator working dir: {err}")))?;
            config.working_dir = Some(dir.display().to_string());
        }
        let working = config.working_dir.as_deref().unwrap_or_default();
        let working = Path::new(working);
        if !working.is_absolute()
            || working
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(config_error(
                "the local working directory must be absolute without traversal",
            ));
        }
        if !working.is_dir() {
            return Err(import_error(
                "project_not_mapped",
                "the project has no local checkout on this node",
            ));
        }
        if app == OrchestratorApp::Opencode && config.service_json.is_none() {
            let xdg = dir.join(ORCHESTRATOR_XDG_DIR);
            config.service_json = Some(
                xdg.join("state")
                    .join("opencode")
                    .join("service.json")
                    .display()
                    .to_string(),
            );
        }
        // The caller resolves the pairing before writing, so a move never persists a
        // stale `session` or `surface` from the previous placement.
        Ok(config)
    }

    fn write_config(&self, config: &OrchestratorConfig) -> Result<(), OrchestratorError> {
        let path = Self::config_path(&self.state_dir, &config.name)?;
        let bytes = serde_json::to_vec_pretty(config)
            .map_err(|_| config_error("the local orchestrator config could not be encoded"))?;
        write_atomic_private(&path, &bytes)
            .map_err(|_| config_error("the local orchestrator config could not be written"))
    }

    /// Writes the app-facing files for `config` and its bound surface.
    ///
    /// The files live in the same 0600/0700 orchestrator directory as `config.json` and are
    /// written through the atomic private helper, so a start or resume is idempotent and a
    /// reader never sees a partial file. An opencode app gets `opencode.json`; every app gets
    /// `AGENTS.md` and the redacted `orchestrator.json`.
    fn write_app_files(&self, config: &OrchestratorConfig, binding: &SurfaceBinding) -> Result<(), OrchestratorError> {
        let dir = Self::dir(&self.state_dir, &config.name)?;
        write_atomic_private(
            &dir.join(ORCHESTRATOR_AGENTS_FILE),
            orchestrator_instructions(config.project.as_ref()).as_bytes(),
        )
        .map_err(|_| config_error("the local app instructions could not be written"))?;
        let record = AppRecord {
            name: config.name.clone(),
            app: config.app,
            project: config.project.clone(),
            session: binding.session.clone(),
            surface: binding.surface.clone(),
            node: self.node_name(),
        };
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|_| config_error("the local app record could not be encoded"))?;
        write_atomic_private(&dir.join(ORCHESTRATOR_RECORD_FILE), &bytes)
            .map_err(|_| config_error("the local app record could not be written"))?;
        if config.app == OrchestratorApp::Opencode {
            let socket = self.state_dir.join(AGENT_SOCKET_FILE).display().to_string();
            let instructions = dir.join(ORCHESTRATOR_AGENTS_FILE).display().to_string();
            let key = "stackspirit";
            let value = serde_json::json!({
                "mcp": {
                    key: {
                        "type": "local",
                        "command": [
                            self.mcp_program(),
                            "mcp",
                            "--agent-socket",
                            socket,
                            "--surface",
                            binding.surface.0,
                        ],
                        "enabled": true,
                    }
                },
                "instructions": [instructions],
            });
            let bytes = serde_json::to_vec_pretty(&value)
                .map_err(|_| config_error("the local opencode config could not be encoded"))?;
            write_atomic_private(&dir.join(ORCHESTRATOR_OPENCODE_FILE), &bytes)
                .map_err(|_| config_error("the local opencode config could not be written"))?;
        }
        Ok(())
    }

    /// Returns the engine program name the app's MCP server runs.
    ///
    /// The bare name is kept (never an absolute path in a generated file): the app is spawned
    /// with a `PATH` enriched by the install directories, so it resolves there.
    /// [`OrchestratorHost::doctor`] reports `mcp_command_resolves: false` when it does not.
    fn mcp_program(&self) -> String {
        "stackspirit".to_owned()
    }

    /// Rewrites the app-facing files after a surface attach, using the persisted config.
    fn refresh_app_files(&self, name: &str, binding: &SurfaceBinding) -> Result<(), OrchestratorError> {
        let config = self
            .config(name)?
            .ok_or_else(|| config_error("the local orchestrator config is missing"))?;
        self.write_app_files(&config, binding)
    }

    /// Reads only the node name from `agent.json`, or `None` before enrollment.
    pub(crate) fn node_name(&self) -> Option<NodeName> {
        let bytes = fs::read(AgentConfig::file_path(&self.state_dir)).ok()?;
        let record: AgentNodeRecord = serde_json::from_slice(&bytes).ok()?;
        Some(record.node)
    }

    fn default_command(&self, app: OrchestratorApp) -> (String, Vec<String>) {
        if let Some(command) = &self.command_override
            && command.app == app
        {
            return (command.program.clone(), command.args.clone());
        }
        match app {
            OrchestratorApp::Opencode => ("opencode".to_owned(), vec!["serve".to_owned()]),
            OrchestratorApp::ClaudeCode => ("claude".to_owned(), Vec::new()),
            OrchestratorApp::Chat => ("stackspirit".to_owned(), vec!["chat".to_owned(), "--agent".to_owned()]),
        }
    }

    /// Returns whether `config` still names the built-in `stackspirit chat --agent` command.
    fn uses_default_chat_command(&self, config: &OrchestratorConfig) -> bool {
        let overridden = self
            .command_override
            .as_ref()
            .is_some_and(|command| command.app == config.app);
        !overridden && config.app == OrchestratorApp::Chat && config.command.as_deref() == Some("stackspirit")
    }

    /// Refuses a default app program that is not installed before a process is spawned.
    ///
    /// The check resolves a bare program name on `PATH`; it never runs `<program> --version`,
    /// so a test or a fake app script is never started just to probe it. A custom command and
    /// an absolute path keep the existing `spawn_failed` behavior.
    fn check_default_capability(&self, config: &OrchestratorConfig) -> Result<(), OrchestratorError> {
        if self
            .command_override
            .as_ref()
            .is_some_and(|command| command.app == config.app)
        {
            return Ok(());
        }
        let Some(program) = config.command.as_deref() else {
            return Ok(());
        };
        if program.contains('/') {
            return Ok(());
        }
        let (default_program, _) = self.default_command(config.app);
        if program != default_program {
            return Ok(());
        }
        let found = if let Some(home) = self.app_home.as_deref() {
            // An explicit app home is a sandbox: only it and the lookup PATH are searched.
            resolve_program(program, self.path_lookup.as_deref()).is_some()
                || APP_HOME_DIRS
                    .iter()
                    .any(|rel| is_executable_file(&home.join(rel).join(program)))
        } else {
            let home = std::env::var_os("HOME");
            let resolved = resolve_app_program(
                program,
                config.app,
                self.path_lookup.as_deref(),
                home.as_deref().map(Path::new),
            )?;
            resolved.contains('/') || resolve_program(program, self.path_lookup.as_deref()).is_some()
        };
        if found {
            return Ok(());
        }
        Err(OrchestratorError::new(
            "capability_missing",
            format!("the local {program} binary is not installed or not on PATH"),
            false,
        ))
    }

    /// Keeps a piped stdin handle open for one interactive app host.
    fn hold_stdin(&self, name: &str, stdin: Option<ChildStdin>) {
        let mut holds = self
            .stdin_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        holds.remove(name);
        if let Some(stdin) = stdin {
            holds.insert(name.to_owned(), stdin);
        }
    }

    /// Drops the piped stdin handle that kept one interactive app host alive.
    fn release_stdin(&self, name: &str) {
        self.stdin_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
    }

    /// Stops or degrades a prepared host after a failed attach or app-file refresh.
    fn fail_prepared(&self, prepared: &PreparedHost, error: OrchestratorError) -> OrchestratorResult {
        if prepared.state == OrchestratorNodeState::Starting {
            self.abort(&prepared.name);
        } else {
            let _ = self.set_state(
                &prepared.name,
                OrchestratorNodeState::Degraded,
                Some(error.message.clone()),
            );
        }
        let state = if prepared.state == OrchestratorNodeState::Starting {
            OrchestratorNodeState::Failed
        } else {
            OrchestratorNodeState::Degraded
        };
        failed_result(&prepared.request_id, state, error)
    }

    /// Stops a fresh process and removes its state after a failed attach.
    fn abort(&self, name: &str) {
        if let Ok(Some(state)) = self.state(name)
            && let Some(pid) = state.pid
        {
            stop_process(pid, self.stop_grace);
        }
        self.release_stdin(name);
        remove_host_state(&self.state_dir, name);
    }

    fn set_state(
        &self,
        name: &str,
        state: OrchestratorNodeState,
        detail: Option<String>,
    ) -> Result<(), OrchestratorError> {
        let Some(mut current) = self.state(name)? else {
            return Ok(());
        };
        current.state = state;
        current.detail = detail.map(|text| redact_detail(&text));
        if state == OrchestratorNodeState::Stopped || state == OrchestratorNodeState::Failed {
            current.pid = None;
            clear_native_session(&self.state_dir, name);
        }
        write_host_state(&self.state_dir, &current)
    }

    fn states(&self) -> Result<Vec<OrchestratorHostState>, OrchestratorError> {
        let entries = match fs::read_dir(Self::root(&self.state_dir)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(config_error("the orchestrator directory could not be read")),
        };
        let mut states = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if validate_name(&name).is_err() {
                continue;
            }
            if let Some(state) = self.state(&name)? {
                states.push(state);
            }
        }
        Ok(states)
    }
}

/// Validates a name used as one directory below `orchestrators/`.
pub fn validate_name(name: &str) -> Result<(), OrchestratorError> {
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    if safe {
        Ok(())
    } else {
        Err(OrchestratorError::new(
            "invalid_name",
            "invalid orchestrator name; use letters, digits, '.', '_' or '-'",
            false,
        ))
    }
}

fn resolve_binding(state_dir: &Path, config: &mut OrchestratorConfig) -> Result<SurfaceBinding, OrchestratorError> {
    // The home-issued pairing file wins over a stale `config.session`: a move keeps the
    // home's session id and re-materializes the local config around it.
    if let Some(surface) = config.surface.clone() {
        validate_surface_id(&surface).map_err(|_| config_error("the configured surface id is not a ULID"))?;
        if let Some(binding) = pairing_binding(state_dir, &surface)? {
            config.surface = Some(binding.surface.clone());
            config.session = Some(binding.session.clone());
            return Ok(binding);
        }
        // A revoked, needs_pair or missing surface is never started again.
    }
    let configured_session = config.session.clone();
    config.surface = None;
    config.session = None;
    let Some(binding) = unrecorded_pairing(state_dir, &config.name, Some(config.app), configured_session.as_ref())?
    else {
        return Err(import_error(
            "surface_missing",
            "pair a surface for this orchestrator before starting it",
        ));
    };
    config.surface = Some(binding.surface.clone());
    config.session = Some(binding.session.clone());
    Ok(binding)
}

/// Returns the home-issued binding stored beside one surface, when it is still active.
fn pairing_binding(state_dir: &Path, surface: &SurfaceId) -> Result<Option<SurfaceBinding>, OrchestratorError> {
    let dir = AgentConfig::surface_dir(state_dir, surface);
    if !dir.is_dir() || !pairing_is_active(&dir) {
        return Ok(None);
    }
    let path = dir.join(crate::config::SURFACE_SESSION_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(config_error("the paired surface binding could not be read")),
    };
    let Ok(session) = SessionId::parse(text.trim()) else {
        return Ok(None);
    };
    Ok(Some(SurfaceBinding {
        surface: surface.clone(),
        session,
    }))
}

/// Returns whether one surface directory may be attached by an orchestrator.
///
/// A `session` file is written only after a successful pairing, so a directory that has
/// one is usable even when it predates the local `state` file. An explicit `needs_pair`
/// or `revoked` state is dead and is never selected, whatever else the directory holds.
fn pairing_is_active(dir: &Path) -> bool {
    match fs::read_to_string(dir.join(crate::surface_state::SURFACE_STATE_FILE)) {
        Ok(text) => !matches!(text.trim(), "needs_pair" | "revoked"),
        Err(_) => true,
    }
}

/// One paired surface the orchestrator could own.
struct PairedCandidate {
    binding: SurfaceBinding,
    app: Option<String>,
    label: Option<String>,
    last_seen: std::time::SystemTime,
}

/// The `app` a StackSpirit Desktop surface (`kind: chat`) is paired under.
const DESKTOP_SURFACE_APP: &str = "stackspirit";

/// Returns the app names a paired surface of `app` is recorded under.
fn app_matches(app: OrchestratorApp, recorded: &str) -> bool {
    match app {
        OrchestratorApp::Opencode => recorded == "opencode",
        OrchestratorApp::ClaudeCode => matches!(recorded, "claude-code" | "claude_code" | "claude"),
        OrchestratorApp::Chat => recorded == "chat",
    }
}

fn read_small(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// Resolves the surface of an orchestrator whose record names none.
///
/// Active pairings are narrowed in order: a single pairing wins; then the pairings bound to
/// the configured session; then those whose recorded app matches the orchestrator's app. One
/// survivor is used and none is `None`. Several are `surface_ambiguous`, listing the safe
/// candidates and the exact fix command.
fn unrecorded_pairing(
    state_dir: &Path,
    name: &str,
    app: Option<OrchestratorApp>,
    session: Option<&SessionId>,
) -> Result<Option<SurfaceBinding>, OrchestratorError> {
    let mut found: Vec<PairedCandidate> = Vec::new();
    let dir = AgentConfig::surfaces_dir(state_dir);
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(config_error("the paired surface directory could not be read")),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !pairing_is_active(&path) {
            continue;
        }
        let Some(surface) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let surface = SurfaceId(surface.to_owned());
        if validate_surface_id(&surface).is_err() {
            continue;
        }
        let Ok(text) = fs::read_to_string(path.join(crate::config::SURFACE_SESSION_FILE)) else {
            continue;
        };
        let Ok(session) = SessionId::parse(text.trim()) else {
            continue;
        };
        let last_seen = [
            crate::config::SURFACE_SESSION_FILE,
            crate::surface_state::SURFACE_STATE_FILE,
        ]
        .iter()
        .filter_map(|file| fs::metadata(path.join(file)).and_then(|meta| meta.modified()).ok())
        .max()
        .unwrap_or(std::time::UNIX_EPOCH);
        found.push(PairedCandidate {
            binding: SurfaceBinding { surface, session },
            app: read_small(&path.join(crate::config::SURFACE_APP_FILE)),
            label: read_small(&path.join(crate::config::SURFACE_LABEL_FILE)),
            last_seen,
        });
    }
    found.sort_by(|a, b| a.binding.surface.0.cmp(&b.binding.surface.0));
    if found.len() > 1
        && let Some(session) = session
    {
        let bound: Vec<usize> = (0..found.len())
            .filter(|i| &found[*i].binding.session == session)
            .collect();
        if bound.len() == 1 {
            return Ok(Some(found.swap_remove(bound[0]).binding));
        }
        if !bound.is_empty() {
            let mut keep = 0;
            found.retain(|_| {
                keep += 1;
                bound.contains(&(keep - 1))
            });
        }
    }
    // The dedicated StackSpirit Desktop surface (`stackspirit` app) wins over any other
    // pairing for the same session, so a legacy OpenCode Desktop surface is never chosen
    // for the embedded MCP and the Desktop window keeps its own writer lease.
    if found.len() > 1 {
        let desktop: Vec<usize> = (0..found.len())
            .filter(|i| found[*i].app.as_deref() == Some(DESKTOP_SURFACE_APP))
            .collect();
        if desktop.len() == 1 {
            return Ok(Some(found.swap_remove(desktop[0]).binding));
        }
    }
    if found.len() > 1
        && let Some(app) = app
    {
        let matching: Vec<usize> = (0..found.len())
            .filter(|i| {
                found[*i]
                    .app
                    .as_deref()
                    .is_some_and(|recorded| app_matches(app, recorded))
            })
            .collect();
        if !matching.is_empty() {
            let mut keep = 0;
            found.retain(|_| {
                keep += 1;
                matching.contains(&(keep - 1))
            });
        }
    }
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.pop().map(|candidate| candidate.binding)),
        _ => Err(ambiguous_error(name, &found)),
    }
}

/// Builds the typed `surface_ambiguous` error: safe candidate facts and the fix command only.
fn ambiguous_error(name: &str, candidates: &[PairedCandidate]) -> OrchestratorError {
    let mut message = format!("more than one paired surface could own orchestrator {name}; candidates:");
    for candidate in candidates {
        let seen = candidate
            .last_seen
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|age| i64::try_from(age.as_secs()).ok())
            .map(|secs| Timestamp::from_unix_secs(secs).as_rfc3339())
            .unwrap_or_else(|| "-".to_owned());
        message.push_str(&format!(
            "\n  surface {} kind {} label {} last seen {}",
            candidate.binding.surface.0,
            candidate.app.as_deref().unwrap_or("-"),
            candidate.label.as_deref().unwrap_or("-"),
            seen
        ));
    }
    message.push_str(&format!(
        "\nrun: stackspirit agent orchestrator set-surface {name} <surface-id>"
    ));
    OrchestratorError::new("surface_ambiguous", message, false)
}

fn binding_from(session: Option<SessionId>, surface: Option<SurfaceId>) -> Result<SurfaceBinding, OrchestratorError> {
    match (surface, session) {
        (Some(surface), Some(session)) => Ok(SurfaceBinding { surface, session }),
        _ => Err(config_error("the local config has no surface binding")),
    }
}

/// Resolves a bare program name on `path`, or the process `PATH` when none is given.
fn resolve_program(program: &str, path: Option<&Path>) -> Option<PathBuf> {
    if program.contains('/') {
        let path = Path::new(program);
        return is_executable_file(path).then(|| path.to_path_buf());
    }
    let path = path
        .map(|dir| dir.as_os_str().to_owned())
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Per-user install directories searched (relative to `$HOME`) when a bare app name is not on
/// `PATH`, as under macOS launchd where `PATH` is only `/usr/bin:/bin:/usr/sbin:/sbin`.
const APP_HOME_DIRS: [&str; 6] = [
    ".local/bin",
    ".opencode-v2/bin",
    ".opencode/bin",
    ".claude/local",
    ".cargo/bin",
    "bin",
];
/// Absolute install directories: Homebrew, `/usr/local` and the app bundles that ship the CLIs.
const APP_ABSOLUTE_DIRS: [&str; 9] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/Applications/StackSpirit.app/Contents/MacOS",
    "/Applications/StackSpirit.app/Contents/Resources/bin",
    "/Applications/StackSpirit.app/Contents/Resources/binaries",
    "/Applications/OpenCode.app/Contents/MacOS",
    "/Applications/OpenCode.app/Contents/Resources/bin",
    "/Applications/Claude.app/Contents/MacOS",
    "/usr/bin",
];

/// Returns the extra directories worth searching for app binaries, in priority order.
fn app_search_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    home.into_iter()
        .flat_map(|home| APP_HOME_DIRS.iter().map(move |rel| home.join(rel)))
        .chain(APP_ABSOLUTE_DIRS.iter().map(PathBuf::from))
        .collect()
}

/// Builds the `PATH` handed to an app: the base search path first, then the directory of the
/// resolved program and the common install directories, without duplicates.
fn enriched_path(base: Option<&Path>, program: &str, home: Option<&Path>) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = base
        .map(|dir| dir.as_os_str().to_owned())
        .or_else(|| std::env::var_os("PATH"))
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let mut extra = Vec::new();
    if let Some(parent) = Path::new(program).parent()
        && program.contains('/')
        && !parent.as_os_str().is_empty()
    {
        extra.push(parent.to_path_buf());
    }
    extra.extend(app_search_dirs(home));
    for dir in extra {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
}

/// Returns whether a stored config lacks a launch field that `Start` would have filled.
fn config_needs_materializing(config: &OrchestratorConfig) -> bool {
    config
        .command
        .as_deref()
        .is_none_or(|command| command.trim().is_empty())
        || config.working_dir.is_none()
        || (config.app == OrchestratorApp::Opencode && config.service_json.is_none())
}

/// Returns the program's bare file name when it is safe to show in a typed detail.
fn safe_program_name(program: &str) -> Option<String> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
    ok.then(|| name.to_owned())
}

/// Validates an app program and resolves it to a spawnable path.
///
/// A NUL byte or control character is always rejected. A path containing `/` is kept as is.
/// A bare name (or, for `opencode`, an empty one) is looked up on `PATH` first, then in the
/// common user, Homebrew and app-bundle install directories; when nothing is found the bare
/// name is kept so the spawn reports its own error.
fn resolve_app_program(
    program: &str,
    app: OrchestratorApp,
    path_lookup: Option<&Path>,
    home: Option<&Path>,
) -> Result<String, OrchestratorError> {
    let unusable = || import_error("config_invalid", "the local app command is not usable");
    if program.contains('\0') || program.chars().any(char::is_control) {
        return Err(unusable());
    }
    let name = if program.trim().is_empty() {
        if app != OrchestratorApp::Opencode {
            return Err(unusable());
        }
        "opencode"
    } else if program.contains('/') {
        return Ok(program.to_owned());
    } else {
        program
    };
    if resolve_program(name, path_lookup).is_some() {
        // Keep the bare name when PATH finds it, so the PATH override still applies.
        return Ok(name.to_owned());
    }
    for dir in app_search_dirs(home) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Ok(candidate.display().to_string());
        }
    }
    Ok(name.to_owned())
}

/// A freshly spawned app and its optional startup-output reader.
struct SpawnedApp {
    child: Child,
    startup: Option<StartupCapture>,
}

/// One readiness event printed by an app before it accepts requests.
enum StartupEvent {
    Listening(String),
    Password(String),
}

/// The bounded, in-memory view of an app's startup output.
struct StartupCapture {
    events: mpsc::Receiver<StartupEvent>,
    active: Arc<AtomicBool>,
}

impl Drop for StartupCapture {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_app(
    program: &str,
    args: &[String],
    working_dir: &Path,
    state_dir: &Path,
    name: &str,
    app: OrchestratorApp,
    capture_output: bool,
    path_lookup: Option<&Path>,
) -> Result<SpawnedApp, OrchestratorError> {
    let resolved = resolve_app_program(
        program,
        app,
        path_lookup,
        std::env::var_os("HOME").as_deref().map(Path::new),
    )?;
    let program = resolved.as_str();
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err(import_error(
            "config_invalid",
            "a local app argument contains a NUL byte",
        ));
    }
    let dir = OrchestratorHost::dir(state_dir, name)?;
    let xdg = dir.join(ORCHESTRATOR_XDG_DIR);
    for leaf in ["config", "data", "state", "cache"] {
        ensure_private_dir(&xdg.join(leaf))
            .map_err(|_| config_error("the private app directory could not be created"))?;
    }
    let interactive = matches!(app, OrchestratorApp::Chat | OrchestratorApp::ClaudeCode);
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(working_dir)
        .env("XDG_CONFIG_HOME", xdg.join("config"))
        .env("XDG_DATA_HOME", xdg.join("data"))
        .env("XDG_STATE_HOME", xdg.join("state"))
        .env("XDG_CACHE_HOME", xdg.join("cache"))
        .env("STACKSPIRIT_ORCHESTRATOR_APP", app_name(app))
        // Durable, verifiable identity: a reap matches these in /proc/<pid>/environ.
        .env(ORCHESTRATOR_MARKER_ENV, name)
        .env(AGENT_HOME_MARKER_ENV, state_dir)
        .stdin(if interactive { Stdio::piped() } else { Stdio::null() })
        .stdout(if capture_output { Stdio::piped() } else { Stdio::null() })
        .stderr(if capture_output { Stdio::piped() } else { Stdio::null() })
        .process_group(0);
    if app == OrchestratorApp::Opencode {
        // opencode reads its global `opencode.json` and `AGENTS.md` from this directory. The
        // app's working directory stays the project checkout, which is never written to.
        command.env(ORCHESTRATOR_CONFIG_DIR_ENV, &dir);
    }
    if app == OrchestratorApp::Chat {
        // `stackspirit chat --agent` must use the same agent state as the host that started it.
        command.env("STACKSPIRIT_AGENT_HOME", state_dir);
    }
    if let Some(path) = enriched_path(path_lookup, program, std::env::var_os("HOME").as_deref().map(Path::new)) {
        command.env("PATH", path);
    }
    let mut child = command.spawn().map_err(|_| {
        let message = match safe_program_name(program) {
            Some(name) => format!("the app command `{name}` could not be started"),
            None => "the app command could not be started".to_owned(),
        };
        OrchestratorError::new("spawn_failed", &message, true)
    })?;
    let startup = if capture_output {
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (sender, events) = mpsc::channel();
        let active = Arc::new(AtomicBool::new(true));
        let mut readers_ok = true;
        if let Some(stdout) = stdout {
            let sender = sender.clone();
            let active = Arc::clone(&active);
            let thread = thread::Builder::new()
                .name(format!("stackspirit-orchestrator-stdout-{name}"))
                .spawn(move || read_startup_stdout(stdout, sender, active));
            readers_ok &= thread.is_ok();
        }
        if let Some(stderr) = stderr {
            let thread = thread::Builder::new()
                .name(format!("stackspirit-orchestrator-stderr-{name}"))
                .spawn(move || drain_output(stderr));
            readers_ok &= thread.is_ok();
        }
        drop(sender);
        if !readers_ok {
            let _ = child.kill();
            let _ = child.wait();
            return Err(OrchestratorError::new(
                "spawn_failed",
                "the app output could not be read",
                true,
            ));
        }
        Some(StartupCapture { events, active })
    } else {
        None
    };
    Ok(SpawnedApp { child, startup })
}

/// Reads bounded stdout lines until EOF and reports only startup readiness.
fn read_startup_stdout(mut reader: impl Read, sender: mpsc::Sender<StartupEvent>, active: Arc<AtomicBool>) {
    let mut line = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => return,
        };
        for byte in &chunk[..read] {
            if *byte == b'\n' {
                report_startup_line(&line, &sender, &active);
                line.clear();
            } else if line.len() < STARTUP_LINE_MAX {
                line.push(*byte);
            }
        }
    }
    if !line.is_empty() {
        report_startup_line(&line, &sender, &active);
    }
}

fn report_startup_line(line: &[u8], sender: &mpsc::Sender<StartupEvent>, active: &AtomicBool) {
    if !active.load(Ordering::Relaxed) {
        return;
    }
    let text = String::from_utf8_lossy(line);
    if let Some(url) = parse_listening_line(&text) {
        let _ = sender.send(StartupEvent::Listening(url));
    } else if let Some(password) = parse_password_line(&text) {
        let _ = sender.send(StartupEvent::Password(password));
    }
}

/// Drains a pipe so the child never blocks on a full OS buffer.
fn drain_output(mut reader: impl Read) {
    let mut chunk = [0u8; 4096];
    while reader.read(&mut chunk).is_ok_and(|read| read > 0) {}
}

fn parse_listening_line(line: &str) -> Option<String> {
    let line = line.trim();
    let rest = line
        .strip_prefix("server listening on ")
        .or_else(|| line.strip_prefix("listening on "))?;
    let url = rest.split_whitespace().next()?;
    is_loopback_url(url).then(|| url.to_owned())
}

fn parse_password_line(line: &str) -> Option<String> {
    let secret = line.trim().strip_prefix("server password ")?.trim();
    (!secret.is_empty() && secret.len() <= STARTUP_LINE_MAX).then(|| secret.to_owned())
}

/// Returns whether `url` is a loopback HTTP URL with a usable non-zero port.
fn is_loopback_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let Some((host, port)) = rest.rsplit_once(':') else {
        return false;
    };
    matches!(host, "127.0.0.1" | "localhost") && port.trim_end_matches('/').parse::<u16>().is_ok_and(|port| port != 0)
}

/// Waits for an app-written `service.json` or an app-printed loopback URL.
fn wait_for_service(
    path: &Path,
    child: &mut Child,
    timeout: Duration,
    capture: Option<&StartupCapture>,
) -> Result<(), OrchestratorError> {
    let pid = child.id();
    let deadline = Instant::now() + timeout;
    let mut invalid_since: Option<Instant> = None;
    let mut url: Option<String> = None;
    let mut password: Option<String> = None;
    let mut materialized: Option<(String, Option<String>)> = None;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return Err(OrchestratorError::new(
                    "app_exited",
                    "the app exited before it became healthy",
                    true,
                ));
            }
            Ok(None) => {}
            Err(_) => {
                return Err(OrchestratorError::new(
                    "app_exited",
                    "the app exit status could not be read",
                    true,
                ));
            }
        }
        match read_service(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.code == "service_missing" => invalid_since = None,
            Err(error) if error.code == "config_invalid" && materialized.is_none() => {
                // The app may be writing the file while it is read. Retry a short window
                // before treating genuinely malformed content as a failed start.
                let started = *invalid_since.get_or_insert_with(Instant::now);
                if started.elapsed() >= SERVICE_INVALID_GRACE {
                    return Err(error);
                }
            }
            // A file materialized from stdout is rewritten once the password line arrives;
            // its temporary missing password is not an app failure.
            Err(_) if materialized.is_some() => {}
            Err(error) => return Err(error),
        }
        if let Some(capture) = capture {
            while let Ok(event) = capture.events.try_recv() {
                match event {
                    StartupEvent::Listening(found) => url = Some(found),
                    StartupEvent::Password(secret) => password = Some(secret),
                }
            }
            if let Some(found) = url.as_deref() {
                let key = (found.to_owned(), password.clone());
                if materialized.as_ref() != Some(&key) {
                    materialize_service(path, found, password.as_deref(), pid)?;
                    materialized = Some(key);
                }
                if read_service(path).is_ok() {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(OrchestratorError::new(
                "service_timeout",
                "the app did not become healthy before the start timeout",
                true,
            ));
        }
        thread::sleep(ORCHESTRATOR_POLL);
    }
}

/// Writes the private `service.json` an app only printed on stdout.
fn materialize_service(path: &Path, url: &str, password: Option<&str>, pid: u32) -> Result<(), OrchestratorError> {
    let port = url_port(url).ok_or_else(|| config_error("the app printed no usable loopback port"))?;
    let mut value = serde_json::Map::new();
    value.insert("version".to_owned(), serde_json::Value::String("stdout".to_owned()));
    value.insert("url".to_owned(), serde_json::Value::String(url.to_owned()));
    value.insert("port".to_owned(), serde_json::Value::from(port));
    value.insert("pid".to_owned(), serde_json::Value::from(pid));
    if let Some(password) = password {
        value.insert("password".to_owned(), serde_json::Value::String(password.to_owned()));
    }
    let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(value))
        .map_err(|_| config_error("the app service state could not be encoded"))?;
    write_atomic_private(path, &bytes).map_err(|_| config_error("the app service state could not be written"))
}

/// Fails a `chat` or `claude` start when the process exits during its first moments.
fn wait_for_initial_liveness(
    child: &mut Child,
    app: OrchestratorApp,
    window: Duration,
) -> Result<(), OrchestratorError> {
    let deadline = Instant::now() + window;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return Err(OrchestratorError::new(
                    "app_exited",
                    format!("the {} app exited during startup", app_name(app)),
                    false,
                ));
            }
            Ok(None) => {}
            Err(_) => {
                return Err(OrchestratorError::new(
                    "app_exited",
                    format!("the {} app exited during startup", app_name(app)),
                    false,
                ));
            }
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// One app service state. Deliberately not `Debug`: `password` is a secret.
#[derive(Deserialize)]
struct ServiceState {
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    password: String,
    /// App-side session id, when the app's own service file carries one.
    #[serde(default)]
    native_session_id: Option<String>,
}

/// The private endpoint values read from an app's service file.
struct ServiceEndpoint {
    url: String,
    native_session_id: Option<String>,
    auth: OrchestratorAuth,
}

/// Reads the live loopback endpoint from the 0600 app service file.
///
/// A missing file is `Ok(None)`: a stopped host has no endpoint. Every failure is typed
/// and path-free; the service path, port and password never appear in the message.
fn read_service_endpoint(path: &Path) -> Result<Option<ServiceEndpoint>, OrchestratorError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(config_error("the app service.json could not be read")),
    };
    if !metadata.is_file() {
        return Err(config_error("the app service.json is not a regular file"));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(config_error("the app service.json is wider than 0600"));
    }
    let bytes = fs::read(path).map_err(|_| config_error("the app service.json could not be read"))?;
    let state: ServiceState =
        serde_json::from_slice(&bytes).map_err(|_| config_error("the app service.json is not valid JSON"))?;
    if state.password.is_empty() {
        return Err(config_error("the app service.json has no service password"));
    }
    let url = state.url.as_deref().unwrap_or_default();
    let port = state
        .port
        .filter(|port| *port != 0)
        .or_else(|| url_port(url))
        .ok_or_else(|| config_error("the app service.json has no usable loopback port"))?;
    if !url.is_empty() && !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")) {
        return Err(config_error("the app service.json does not name a loopback URL"));
    }
    Ok(Some(ServiceEndpoint {
        url: format!("http://127.0.0.1:{port}"),
        native_session_id: state.native_session_id,
        auth: OrchestratorAuth {
            header: "Authorization".to_owned(),
            scheme: "Basic".to_owned(),
            username: "opencode".to_owned(),
            password: state.password,
        },
    }))
}

fn read_service(path: &Path) -> Result<(), OrchestratorError> {
    let metadata = fs::metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            OrchestratorError::new("service_missing", "the app has not written service.json yet", true)
        } else {
            config_error("the app service.json could not be read")
        }
    })?;
    if !metadata.is_file() {
        return Err(config_error("the app service.json is not a regular file"));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(config_error("the app service.json is wider than 0600"));
    }
    let bytes = fs::read(path).map_err(|_| config_error("the app service.json could not be read"))?;
    let state: ServiceState =
        serde_json::from_slice(&bytes).map_err(|_| config_error("the app service.json is not valid JSON"))?;
    if state.password.is_empty() {
        return Err(config_error("the app service.json has no service password"));
    }
    let port = state
        .port
        .filter(|port| *port != 0)
        .or_else(|| state.url.as_deref().and_then(url_port))
        .ok_or_else(|| config_error("the app service.json has no usable loopback port"))?;
    if let Some(url) = state.url.as_deref()
        && !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
    {
        return Err(config_error("the app service.json does not name a loopback URL"));
    }
    let _ = port;
    Ok(())
}

fn url_port(url: &str) -> Option<u16> {
    let (_, port) = url.rsplit_once(':')?;
    let port = port.trim_end_matches('/');
    port.parse::<u16>().ok().filter(|port| *port != 0)
}

/// The private hint the bridge writes beside `host.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NativeSessionState {
    native_session_id: String,
}

/// Writes one app-side session id 0600 beside the host state.
///
/// The bridge calls this on first sight and whenever the app switches to another session.
/// The file carries only the id: never the service URL, password or any local path.
pub(crate) fn write_native_session_file(path: &Path, native_session_id: &str) -> Result<(), AgentError> {
    let id = native_session_id.trim();
    if id.is_empty() || id.chars().any(char::is_control) {
        return Err(AgentError::Config(
            "the app reported an unusable native session id".to_owned(),
        ));
    }
    let value = NativeSessionState {
        native_session_id: id.to_owned(),
    };
    let bytes = serde_json::to_vec_pretty(&value)
        .map_err(|error| AgentError::Config(format!("the native session hint could not be encoded: {error}")))?;
    write_atomic_private(path, &bytes)
}

/// Reads the app-side session id from a hint file; `None` when it is missing or unusable.
pub(crate) fn read_native_session_file(path: &Path) -> Option<String> {
    let state: NativeSessionState = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let id = state.native_session_id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// Reads one app-side session id hint, tightening a file left wider than 0600.
fn read_native_session_id(state_dir: &Path, name: &str) -> Result<Option<String>, OrchestratorError> {
    let path = OrchestratorHost::native_session_path(state_dir, name)?;
    match fs::read(&path) {
        Ok(bytes) => {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            let state: NativeSessionState = serde_json::from_slice(&bytes)
                .map_err(|_| config_error("the local native session hint is not valid JSON"))?;
            let id = state.native_session_id.trim();
            Ok((!id.is_empty()).then(|| id.to_owned()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(config_error("the local native session hint could not be read")),
    }
}

/// Removes one app-side session id hint; a missing file is not an error.
fn clear_native_session(state_dir: &Path, name: &str) {
    if let Ok(path) = OrchestratorHost::native_session_path(state_dir, name) {
        let _ = fs::remove_file(path);
    }
}

/// Removes the pid/state file and the native-session hint of one stopped host.
fn remove_host_state(state_dir: &Path, name: &str) {
    if let Ok(path) = OrchestratorHost::host_path(state_dir, name) {
        let _ = fs::remove_file(path);
    }
    clear_native_session(state_dir, name);
}

fn read_host_state(path: &Path) -> Result<Option<OrchestratorHostState>, OrchestratorError> {
    match fs::read(path) {
        Ok(bytes) => {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| config_error("the local host state is not valid JSON"))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(config_error("the local host state could not be read")),
    }
}

fn write_host_state(state_dir: &Path, state: &OrchestratorHostState) -> Result<(), OrchestratorError> {
    let path = OrchestratorHost::host_path(state_dir, &state.name)?;
    let mut state = state.clone();
    state.detail = state.detail.as_deref().map(redact_detail);
    let bytes =
        serde_json::to_vec_pretty(&state).map_err(|_| config_error("the local host state could not be encoded"))?;
    write_atomic_private(&path, &bytes).map_err(|_| config_error("the local host state could not be written"))
}

pub(crate) fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), AgentError> {
    let parent = path
        .parent()
        .ok_or_else(|| AgentError::Config("a private file has no parent directory".to_owned()))?;
    ensure_private_dir(parent)?;
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".tmp-{}-{counter}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn failed_result(request_id: &str, state: OrchestratorNodeState, error: OrchestratorError) -> OrchestratorResult {
    OrchestratorResult::failed(request_id, state, error)
}

fn config_error(message: &str) -> OrchestratorError {
    OrchestratorError::new("config_invalid", message, false)
}

/// Adds the orchestrator name to an endpoint read failure, keeping its code and class.
fn endpoint_error(name: &str, error: OrchestratorError) -> OrchestratorError {
    OrchestratorError::new(
        &error.code,
        format!("orchestrator {name}: {}", error.message),
        error.retryable,
    )
}

fn import_error(code: &str, message: &str) -> OrchestratorError {
    OrchestratorError::new(code, message, false)
}

/// Returns the stable CLI-ish name of an app.
pub fn app_name(app: OrchestratorApp) -> &'static str {
    match app {
        OrchestratorApp::Opencode => "opencode",
        OrchestratorApp::ClaudeCode => "claude-code",
        OrchestratorApp::Chat => "chat",
    }
}

/// Redacts absolute paths and obvious secret assignments from free text.
pub fn redact_detail(text: &str) -> String {
    let mut words = Vec::new();
    for word in text.split_whitespace() {
        let bare = word.trim_start_matches(['(', '[', '{', '\'', '"']);
        let lower = bare.to_ascii_lowercase();
        let looks_like_secret = lower.contains('=')
            && ["token", "password", "secret", "apikey", "api_key", "code"]
                .iter()
                .any(|key| lower.contains(key));
        if bare.starts_with('/') || bare.starts_with("~/") {
            words.push("<path>".to_owned());
        } else if looks_like_secret {
            words.push("<redacted>".to_owned());
        } else {
            words.push(word.to_owned());
        }
    }
    words.join(" ").chars().take(512).collect()
}

/// Returns whether `pid` names a live process (not this process and not pid 1).
pub(crate) fn process_alive(pid: u32) -> bool {
    if !valid_pid(pid) || pid == std::process::id() {
        return false;
    }
    let signalled = Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    // An exited but unreaped child still answers `kill -0`; it is not a live app.
    signalled && !reap::is_zombie(pid)
}

fn valid_pid(pid: u32) -> bool {
    pid > 1 && pid != std::process::id()
}

/// Stops one app process group: TERM, a bounded wait, then KILL and a short reap wait.
fn stop_process(pid: u32, grace: Duration) {
    if !process_alive(pid) {
        return;
    }
    let _ = signal_group(pid, "-TERM");
    if wait_for_exit(pid, grace) {
        return;
    }
    let _ = signal_group(pid, "-KILL");
    let _ = wait_for_exit(pid, stop_kill_wait());
}

fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !process_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn stop_kill_wait() -> Duration {
    Duration::from_secs(1)
}

fn signal_group(pgid: u32, signal: &str) -> Result<(), AgentError> {
    if !valid_pid(pgid) {
        return Err(AgentError::Config(
            "refusing to signal an invalid process group".to_owned(),
        ));
    }
    if own_process_group() == Some(pgid) {
        return Err(AgentError::Config(
            "refusing to signal this process's own group".to_owned(),
        ));
    }
    let output = Command::new("kill")
        .arg(signal)
        .arg("--")
        .arg(format!("-{pgid}"))
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("No such process") {
        return Ok(());
    }
    Err(AgentError::Config(
        "the app process group could not be signalled".to_owned(),
    ))
}

fn own_process_group() -> Option<u32> {
    #[cfg(target_os = "linux")]
    if let Some(pgid) = own_process_group_from_proc() {
        return Some(pgid);
    }
    own_process_group_from_ps()
}

#[cfg(target_os = "linux")]
fn own_process_group_from_proc() -> Option<u32> {
    let stat = fs::read_to_string("/proc/self/stat").ok()?;
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 1..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let _ppid = fields.next()?;
    fields.next()?.parse().ok()
}

fn own_process_group_from_ps() -> Option<u32> {
    let pid = std::process::id().to_string();
    let output = Command::new("ps").args(["-o", "pgid=", "-p", &pid]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_refuse_traversal_and_absolute_paths() {
        for name in ["", ".", "..", "../x", "a/b", "/tmp/x", "a\\b", "a\0b", "é"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        for name in ["mac", "mac-studio", "a.b_c-1"] {
            assert!(validate_name(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn redaction_hides_paths_and_assignments() {
        let text = redact_detail("open /srv/owner/x password=abc token=def");
        assert!(!text.contains("/srv"), "{text}");
        assert!(!text.contains("abc"), "{text}");
        assert!(!text.contains("def"), "{text}");
    }
}

#[cfg(test)]
mod default_program_tests {
    use super::*;

    fn make_exec(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stackspirit-ss211-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn empty_opencode_program_uses_path_entry() {
        let dir = scratch("path");
        make_exec(&dir.join("bin/opencode"));
        let got = resolve_app_program("", OrchestratorApp::Opencode, Some(&dir.join("bin")), Some(&dir)).unwrap();
        assert_eq!(got, "opencode");
    }

    #[test]
    fn empty_opencode_program_uses_home_install() {
        let dir = scratch("home");
        let empty_path = dir.join("emptybin");
        fs::create_dir_all(&empty_path).unwrap();
        make_exec(&dir.join(".opencode-v2/bin/opencode"));
        let got = resolve_app_program("", OrchestratorApp::Opencode, Some(&empty_path), Some(&dir)).unwrap();
        assert_eq!(got, dir.join(".opencode-v2/bin/opencode").display().to_string());
    }

    #[test]
    fn empty_opencode_program_falls_back_to_bare_name() {
        let dir = scratch("bare");
        let got = resolve_app_program("", OrchestratorApp::Opencode, Some(&dir), Some(&dir)).unwrap();
        assert!(got == "opencode" || got.ends_with("/opencode"));
    }

    #[test]
    fn empty_program_stays_rejected_for_other_apps() {
        assert!(resolve_app_program("", OrchestratorApp::ClaudeCode, None, None).is_err());
    }

    #[test]
    fn control_characters_and_nul_are_rejected() {
        for bad in ["open\0code", "open\ncode", "\topencode", "\x1b[0m"] {
            let err = resolve_app_program(bad, OrchestratorApp::Opencode, None, None).unwrap_err();
            assert_eq!(err.code, "config_invalid", "{bad:?}");
        }
    }

    #[test]
    fn explicit_program_is_kept() {
        let got = resolve_app_program("/usr/bin/custom", OrchestratorApp::Opencode, None, None).unwrap();
        assert_eq!(got, "/usr/bin/custom");
    }
}

#[cfg(test)]
mod surface_switch_tests {
    use super::*;

    const SURFACE_A: &str = "01J00000000000000000000001";
    const SURFACE_B: &str = "01J00000000000000000000002";
    const SESSION_A: &str = "01J0000000000000000000000A";
    const SESSION_B: &str = "01J0000000000000000000000B";

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stackspirit-ss217-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_exec(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn pair(state: &Path, surface: &str, session: &str) {
        let dir = state.join("surfaces").join(surface);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(crate::config::SURFACE_SESSION_FILE), session).unwrap();
    }

    #[test]
    fn launchd_minimal_path_finds_bare_programs_in_user_and_bundle_dirs() {
        let home = scratch("home");
        let bin = home.join(".opencode-v2/bin/opencode");
        make_exec(&bin);
        let empty = scratch("emptypath");
        for program in ["opencode", ""] {
            let resolved = resolve_app_program(program, OrchestratorApp::Opencode, Some(&empty), Some(&home)).unwrap();
            assert_eq!(resolved, bin.display().to_string(), "{program:?}");
        }
        let claude = home.join(".local/bin/claude");
        make_exec(&claude);
        let resolved = resolve_app_program("claude", OrchestratorApp::ClaudeCode, Some(&empty), Some(&home)).unwrap();
        assert_eq!(resolved, claude.display().to_string());
        // An unknown program stays bare so the spawn reports its own error.
        let resolved = resolve_app_program("nothing-here", OrchestratorApp::Chat, Some(&empty), Some(&home)).unwrap();
        assert_eq!(resolved, "nothing-here");
    }

    #[test]
    fn enriched_path_adds_program_dir_and_install_dirs() {
        let home = scratch("enrich");
        let local = home.join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        let path = enriched_path(
            Some(Path::new("/usr/bin:/bin")),
            "/somewhere/missing/opencode",
            Some(&home),
        )
        .unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert!(dirs.contains(&PathBuf::from("/usr/bin")));
        assert!(dirs.contains(&local));
    }

    fn pair_app(state: &Path, surface: &str, session: &str, app: &str) {
        pair(state, surface, session);
        fs::write(
            state
                .join("surfaces")
                .join(surface)
                .join(crate::config::SURFACE_APP_FILE),
            app,
        )
        .unwrap();
    }

    #[test]
    fn one_pairing_without_a_record_is_used() {
        let state = scratch("one");
        pair(&state, SURFACE_A, SESSION_A);
        let binding = unrecorded_pairing(&state, "o", Some(OrchestratorApp::Opencode), None)
            .unwrap()
            .expect("a binding");
        assert_eq!(binding.surface.0, SURFACE_A);
    }

    #[test]
    fn unrecorded_pairings_narrow_by_app_kind() {
        let state = scratch("kind");
        pair_app(&state, SURFACE_A, SESSION_A, "chat");
        pair_app(&state, SURFACE_B, SESSION_B, "opencode");
        let binding = unrecorded_pairing(&state, "o", Some(OrchestratorApp::Opencode), None)
            .unwrap()
            .expect("a binding");
        assert_eq!(binding.surface.0, SURFACE_B);
        let binding = unrecorded_pairing(&state, "o", Some(OrchestratorApp::Chat), None)
            .unwrap()
            .expect("a binding");
        assert_eq!(binding.surface.0, SURFACE_A);
    }

    #[test]
    fn the_desktop_surface_wins_over_a_legacy_opencode_surface() {
        let state = scratch("desktop");
        pair_app(&state, SURFACE_A, SESSION_A, "opencode");
        pair_app(&state, SURFACE_B, SESSION_A, DESKTOP_SURFACE_APP);
        let session = SessionId::parse(SESSION_A).unwrap();
        let binding = unrecorded_pairing(&state, "o", Some(OrchestratorApp::Opencode), Some(&session))
            .unwrap()
            .expect("a binding");
        assert_eq!(binding.surface.0, SURFACE_B);
    }

    #[test]
    fn several_matching_pairings_are_a_typed_ambiguity_with_the_fix() {
        let state = scratch("ambiguous");
        pair_app(&state, SURFACE_A, SESSION_A, "opencode");
        pair_app(&state, SURFACE_B, SESSION_B, "opencode");
        let error = unrecorded_pairing(&state, "local-stackspirit", Some(OrchestratorApp::Opencode), None).unwrap_err();
        assert_eq!(error.code, "surface_ambiguous");
        assert!(
            error.message.contains(SURFACE_A) && error.message.contains(SURFACE_B),
            "{}",
            error.message
        );
        assert!(
            error
                .message
                .contains("stackspirit agent orchestrator set-surface local-stackspirit <surface-id>"),
            "{}",
            error.message
        );
        assert!(error.message.contains("kind opencode"));
        assert!(!error.message.contains(state.to_str().unwrap()), "no paths");
    }
}
