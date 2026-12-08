//! Harness probing and the one-click connect plan.
//!
//! A probe asks two safe questions without reading any credential file or value:
//!
//! - does the harness executable answer `--version` on this Mac or the Home VPS?
//! - does the harness's own non-interactive status command report a stored sign-in?
//!
//! When a Home VPS harness needs a loopback OAuth callback, the connect plan carries a
//! temporary `ssh -N -L 127.0.0.1:<port>:127.0.0.1:<port>` forward. The desktop host
//! owns that process and tears it down when the sign-in finishes or the app exits.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{SpiritError, SpiritErrorCode};
use crate::harnesses::manifest::{HarnessManifest, HarnessProtocol, HarnessSurface};
use crate::ssh::command::{CommandOutput, CommandSpec};
use crate::ssh::{
    CommandRunner, SshOptions, SshRemote, SshTarget, ssh_command, ssh_command_with_pty,
};

/// Deadline for one binary or auth probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// Upper bound for the managed sign-in command. The desktop host holds the child
/// process; this value is the process deadline if a runner ever executes the spec.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// The managed forward is a long-lived process; it is stopped explicitly.
pub const FORWARD_TIMEOUT: Duration = Duration::from_secs(12 * 60 * 60);

/// Whether a probe ran on this Mac or on the saved Home VPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessTargetKind {
    /// This Mac.
    Local,
    /// The saved Home VPS, over the app-owned SSH connection.
    HomeVps,
}

impl HarnessTargetKind {
    /// Returns the canonical wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::HomeVps => "home_vps",
        }
    }

    /// Returns a short human label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Local · this Mac",
            Self::HomeVps => "Home VPS",
        }
    }
}

impl std::fmt::Display for HarnessTargetKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A validated probe destination. The Home variant carries the same SSH target and
/// options the app uses for every other remote read.
#[derive(Debug, Clone)]
pub enum HarnessProbeTarget {
    /// This Mac.
    Local,
    /// The saved Home VPS.
    HomeVps {
        /// SSH destination.
        target: SshTarget,
        /// App-private known_hosts and identity options.
        options: SshOptions,
    },
}

impl HarnessProbeTarget {
    /// Returns the wire kind.
    #[must_use]
    pub fn kind(&self) -> HarnessTargetKind {
        match self {
            Self::Local => HarnessTargetKind::Local,
            Self::HomeVps { .. } => HarnessTargetKind::HomeVps,
        }
    }
}

/// The result of the binary-presence check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessBinaryState {
    /// The executable answered.
    Found,
    /// The executable is not installed on the target.
    Missing,
    /// The check could not prove either way.
    Unknown,
}

/// The result of the non-interactive auth check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessAuthState {
    /// The harness reported at least one stored sign-in.
    Configured,
    /// The harness reported no sign-in.
    Missing,
    /// The harness has no safe non-interactive check, or the check failed.
    Unknown,
}

/// The shortest honest summary of a probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessReadiness {
    /// Binary present and auth configured.
    Ready,
    /// The binary is missing.
    InstallRequired,
    /// The binary is present but no sign-in was found.
    AuthRequired,
    /// Neither state could be proven.
    Unknown,
}

/// The three-state summary the Settings cards render. A probe always resolves to exactly
/// one of these; there is no pending or loading state, so a Connect button can never be
/// left spinning by an unproven check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCardStatus {
    /// Binary present and a sign-in (or the bundled engine's provider) is proven.
    Ready,
    /// The binary is present but no sign-in was proven.
    InstalledNeedsSignin,
    /// The binary is not installed, or could not be proven installed.
    NotInstalled,
}

/// What a harness can do inside StackSpirit, for the `Orchestrator + Workers` and
/// `Workers` badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCapability {
    /// Can orchestrate the embedded chat and also run as a worker.
    OrchestratorAndWorkers,
    /// Runs only as a worker.
    WorkersOnly,
}

impl HarnessCapability {
    /// Derives the capability from the manifest surface.
    #[must_use]
    pub const fn from_surface(surface: HarnessSurface) -> Self {
        match surface {
            HarnessSurface::OrchestratorAndWorkers => Self::OrchestratorAndWorkers,
            HarnessSurface::WorkersOnlyTerminal => Self::WorkersOnly,
        }
    }

    /// The badge text the UI renders.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::OrchestratorAndWorkers => "Orchestrator + Workers",
            Self::WorkersOnly => "Workers",
        }
    }
}

/// Popularity order used to sort the harness cards. Unknown (custom) harnesses sort after
/// the known ones, keeping their relative order.
pub const HARNESS_POPULARITY: [&str; 7] = [
    "claude-code",
    "codex",
    "cursor-cli",
    "antigravity",
    "opencode",
    "gemini-cli",
    "grok-build",
];

/// Returns the zero-based popularity rank of a harness id (`cursor` is accepted as an
/// alias of `cursor-cli`). Custom harnesses return `HARNESS_POPULARITY.len()`.
#[must_use]
pub fn harness_popularity_rank(id: &str) -> u32 {
    let id = if id == "cursor" { "cursor-cli" } else { id };
    let rank = HARNESS_POPULARITY
        .iter()
        .position(|known| *known == id)
        .unwrap_or(HARNESS_POPULARITY.len());
    u32::try_from(rank).unwrap_or(u32::MAX)
}

/// Overall deadline for one full probe (binary check plus auth check). Each command also
/// has its own [`PROBE_TIMEOUT`]; this bound guarantees the probe resolves even when a
/// runner ignores its per-command timeout.
pub const PROBE_OVERALL_TIMEOUT: Duration = Duration::from_secs(12);

/// What the desktop knows about the bundled StackSpirit engine (OpenCode) on this Mac.
/// Provider names only; never a key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundledEngineSnapshot {
    /// True when the supervisor reports the engine ready.
    pub healthy: bool,
    /// Display names of providers the engine reports as connected.
    pub connected_providers: Vec<String>,
}

/// A path-free probe result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessProbe {
    /// Manifest id.
    pub harness_id: String,
    /// Probe destination.
    pub target: HarnessTargetKind,
    /// Protocol copied from the manifest so a stale renderer cannot mislabel it.
    pub protocol: HarnessProtocol,
    /// Surface copied from the manifest so a stale renderer cannot mislabel it.
    pub surface: HarnessSurface,
    /// True when the harness can back embedded chat.
    pub supports_embedded_chat: bool,
    /// Binary presence.
    pub binary: HarnessBinaryState,
    /// First safe `--version` line, if the binary answered.
    pub version: Option<String>,
    /// Auth status.
    pub auth: HarnessAuthState,
    /// Fixed, safe explanation for the auth status.
    pub auth_detail: String,
    /// Provider display names the harness's own status command listed as signed in
    /// (names only, never a key). Empty when the harness cannot list them.
    #[serde(default)]
    pub auth_providers: Vec<String>,
    /// Computed readiness.
    pub readiness: HarnessReadiness,
    /// Loopback callback port declared by the manifest.
    pub oauth_callback_port: Option<u16>,
    /// True when connecting from the Home VPS uses an automatic loopback forward.
    pub requires_loopback_forward: bool,
    /// Safe warnings for the UI.
    pub warnings: Vec<String>,
    /// The three-state card status.
    #[serde(default = "default_card_status")]
    pub status: HarnessCardStatus,
    /// Capability badge source.
    #[serde(default = "default_capability")]
    pub capability: HarnessCapability,
    /// Popularity rank (lower sorts first).
    #[serde(default)]
    pub popularity_rank: u32,
    /// True when readiness came from the bundled engine rather than a sign-in probe.
    #[serde(default)]
    pub bundled: bool,
}

const fn default_card_status() -> HarnessCardStatus {
    HarnessCardStatus::NotInstalled
}

const fn default_capability() -> HarnessCapability {
    HarnessCapability::WorkersOnly
}

impl HarnessProbe {
    /// True when the probe proved binary and auth.
    #[must_use]
    pub const fn ready(&self) -> bool {
        matches!(self.readiness, HarnessReadiness::Ready)
    }
}

/// Probes one harness on one target. The result never contains raw command output; the
/// version line is redacted and capped, and auth details are fixed copy.
pub async fn probe_harness(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> HarnessProbe {
    probe_harness_with_bundled(manifest, target, runner, None).await
}

/// Probes one harness with a hard overall deadline and the bundled-engine state.
///
/// Always resolves to a [`HarnessCardStatus`]: a hung check becomes `not_installed` /
/// `installed_needs_signin` with a fixed warning instead of leaving Connect loading. For
/// the bundled OpenCode harness on this Mac, a healthy engine with at least one connected
/// provider is `ready` without any `opencode` binary on `PATH`.
pub async fn probe_harness_with_bundled(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
    bundled: Option<&BundledEngineSnapshot>,
) -> HarnessProbe {
    probe_harness_bounded(manifest, target, runner, bundled, PROBE_OVERALL_TIMEOUT).await
}

pub(crate) async fn probe_harness_bounded(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
    bundled: Option<&BundledEngineSnapshot>,
    deadline: Duration,
) -> HarnessProbe {
    let bundled_applies = bundled.filter(|_| {
        manifest.id == crate::harnesses::manifest::DEFAULT_HARNESS_ID
            && matches!(target, HarnessProbeTarget::Local)
    });
    let probe =
        match tokio::time::timeout(deadline, probe_harness_unbounded(manifest, target, runner))
            .await
        {
            Ok(probe) => probe,
            Err(_) => timed_out_probe(manifest, target.kind()),
        };
    finalize_probe(manifest, probe, bundled_applies)
}

fn timed_out_probe(manifest: &HarnessManifest, target: HarnessTargetKind) -> HarnessProbe {
    HarnessProbe {
        harness_id: manifest.id.clone(),
        target,
        protocol: manifest.protocol,
        surface: manifest.surface,
        supports_embedded_chat: manifest.supports_embedded_chat,
        binary: HarnessBinaryState::Unknown,
        version: None,
        auth: HarnessAuthState::Unknown,
        auth_detail: "The check timed out; Connect opens the harness sign-in in a terminal."
            .to_owned(),
        auth_providers: Vec::new(),
        readiness: HarnessReadiness::Unknown,
        oauth_callback_port: manifest.oauth_callback_port,
        requires_loopback_forward: false,
        warnings: vec![format!(
            "The {} check timed out before it could prove the install or sign-in state.",
            manifest.binary
        )],
        status: HarnessCardStatus::NotInstalled,
        capability: HarnessCapability::from_surface(manifest.surface),
        popularity_rank: harness_popularity_rank(&manifest.id),
        bundled: false,
    }
}

fn finalize_probe(
    manifest: &HarnessManifest,
    mut probe: HarnessProbe,
    bundled: Option<&BundledEngineSnapshot>,
) -> HarnessProbe {
    probe.capability = HarnessCapability::from_surface(manifest.surface);
    probe.popularity_rank = harness_popularity_rank(&manifest.id);
    if let Some(engine) = bundled.filter(|engine| engine.healthy) {
        // The bundled engine is the harness: no PATH binary is needed.
        probe.bundled = true;
        probe.binary = HarnessBinaryState::Found;
        probe
            .warnings
            .retain(|warning| !warning.contains("not installed"));
        if engine.connected_providers.is_empty() {
            probe.auth = HarnessAuthState::Missing;
            probe.auth_detail =
                "The bundled engine is running; connect a provider to use it.".to_owned();
            probe.readiness = HarnessReadiness::AuthRequired;
        } else {
            probe.auth = HarnessAuthState::Configured;
            probe.auth_detail =
                "The bundled engine is running with a connected provider. No key was read."
                    .to_owned();
            probe.auth_providers = engine
                .connected_providers
                .iter()
                .map(|name| name.chars().take(60).collect())
                .collect();
            probe.readiness = HarnessReadiness::Ready;
        }
    }
    probe.status = match (probe.binary, probe.readiness) {
        (HarnessBinaryState::Found, HarnessReadiness::Ready) => HarnessCardStatus::Ready,
        (HarnessBinaryState::Found, _) => HarnessCardStatus::InstalledNeedsSignin,
        _ => HarnessCardStatus::NotInstalled,
    };
    probe
}

async fn probe_harness_unbounded(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> HarnessProbe {
    let target_kind = target.kind();
    let binary_argv = vec![manifest.binary.clone(), "--version".to_owned()];
    let binary_result = run_argv(target, runner.clone(), &binary_argv, PROBE_TIMEOUT).await;

    let (binary, version, binary_detail, mut warnings) = match binary_result {
        Ok(output) => classify_binary(manifest, &output, target_kind),
        Err(error) => classify_binary_error(manifest, &error, target_kind),
    };

    let (auth, auth_detail, auth_providers) = if matches!(binary, HarnessBinaryState::Found) {
        probe_auth(manifest, target, runner).await
    } else {
        (
            HarnessAuthState::Unknown,
            "Skipped because the harness binary was not found.".to_owned(),
            Vec::new(),
        )
    };

    let readiness = match (binary, auth) {
        (HarnessBinaryState::Missing, _) => HarnessReadiness::InstallRequired,
        (HarnessBinaryState::Found, HarnessAuthState::Missing) => HarnessReadiness::AuthRequired,
        (HarnessBinaryState::Found, HarnessAuthState::Configured) => HarnessReadiness::Ready,
        _ => HarnessReadiness::Unknown,
    };

    if let Some(detail) = binary_detail {
        warnings.push(detail);
    }
    if matches!(auth, HarnessAuthState::Unknown) && matches!(binary, HarnessBinaryState::Found) {
        warnings.push(
            "The sign-in state cannot be checked non-interactively; Connect opens the harness \
             sign-in in a terminal and re-checks when it exits."
                .to_owned(),
        );
    }
    if manifest.accepts_subscription() {
        warnings.push(
            "Subscription sign-in is governed by the vendor's consumer terms; read the note \
             before connecting."
                .to_owned(),
        );
    }
    let requires_loopback_forward = matches!(target, HarnessProbeTarget::HomeVps { .. })
        && manifest.oauth_callback_port.is_some()
        && !manifest.auth_cmd.trim().is_empty()
        && matches!(binary, HarnessBinaryState::Found);
    if requires_loopback_forward {
        if let Some(port) = manifest.oauth_callback_port {
            warnings.push(format!(
                "Connect opens a temporary loopback SSH forward for 127.0.0.1:{port} so the \
                 browser callback never needs a manual tunnel."
            ));
        }
    }

    HarnessProbe {
        harness_id: manifest.id.clone(),
        target: target.kind(),
        protocol: manifest.protocol,
        surface: manifest.surface,
        supports_embedded_chat: manifest.supports_embedded_chat,
        binary,
        version,
        auth,
        auth_detail,
        auth_providers,
        readiness,
        oauth_callback_port: manifest.oauth_callback_port,
        requires_loopback_forward,
        warnings,
        status: HarnessCardStatus::NotInstalled,
        capability: HarnessCapability::from_surface(manifest.surface),
        popularity_rank: harness_popularity_rank(&manifest.id),
        bundled: false,
    }
}

fn classify_binary(
    manifest: &HarnessManifest,
    output: &CommandOutput,
    target: HarnessTargetKind,
) -> (
    HarnessBinaryState,
    Option<String>,
    Option<String>,
    Vec<String>,
) {
    if target == HarnessTargetKind::HomeVps && output.status == 255 {
        return (
            HarnessBinaryState::Unknown,
            None,
            Some(
                "The SSH connection failed before the harness could answer; retry after \
                 reconnecting the Home VPS."
                    .to_owned(),
            ),
            Vec::new(),
        );
    }
    if output.status == 127 {
        let hint = if manifest.install_cmd.trim().is_empty() {
            format!("{} is not installed on the target.", manifest.binary)
        } else {
            format!(
                "{} is not installed on the target. Install it with: {}",
                manifest.binary, manifest.install_cmd
            )
        };
        return (HarnessBinaryState::Missing, None, Some(hint), Vec::new());
    }
    let version = first_safe_line(output);
    if output.status == 126 {
        return (
            HarnessBinaryState::Found,
            version,
            Some(format!(
                "{} exists but is not executable on the target.",
                manifest.binary
            )),
            Vec::new(),
        );
    }
    if output.status != 0 {
        return (
            HarnessBinaryState::Found,
            version,
            Some(format!(
                "{} answered --version with exit {}; the binary is present.",
                manifest.binary, output.status
            )),
            Vec::new(),
        );
    }
    (HarnessBinaryState::Found, version, None, Vec::new())
}

fn classify_binary_error(
    manifest: &HarnessManifest,
    error: &SpiritError,
    target: HarnessTargetKind,
) -> (
    HarnessBinaryState,
    Option<String>,
    Option<String>,
    Vec<String>,
) {
    let detail = match error.code {
        SpiritErrorCode::SshUnavailable if target == HarnessTargetKind::Local => {
            format!("{} is not installed or is not on PATH.", manifest.binary)
        }
        SpiritErrorCode::SshUnavailable => {
            "The system SSH client is not available for the Home VPS check.".to_owned()
        }
        SpiritErrorCode::RemoteTimeout => {
            format!("The {} binary check timed out.", manifest.binary)
        }
        SpiritErrorCode::SshAuth
        | SpiritErrorCode::HostKeyMismatch
        | SpiritErrorCode::HostNotFound => {
            "The Home VPS could not be reached for the binary check.".to_owned()
        }
        _ => format!(
            "The {} binary check failed: {}",
            manifest.binary, error.message
        ),
    };
    let state = if target == HarnessTargetKind::Local
        && matches!(error.code, SpiritErrorCode::SshUnavailable)
    {
        HarnessBinaryState::Missing
    } else {
        HarnessBinaryState::Unknown
    };
    (state, None, Some(detail), Vec::new())
}

async fn probe_auth(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> (HarnessAuthState, String, Vec<String>) {
    let Some(argv) = safe_auth_probe_argv(manifest) else {
        return (
            HarnessAuthState::Unknown,
            "This harness has no safe non-interactive auth check; Connect opens its sign-in in \
             a terminal."
                .to_owned(),
            Vec::new(),
        );
    };
    let output = match run_argv(target, runner, &argv, PROBE_TIMEOUT).await {
        Ok(output) => output,
        Err(error) => {
            let detail = match error.code {
                SpiritErrorCode::RemoteTimeout => {
                    "The sign-in status check timed out; Connect opens the harness sign-in in a \
                         terminal."
                        .to_owned()
                }
                _ => "The sign-in status check could not run; Connect opens the harness sign-in in a \
                     terminal."
                    .to_owned(),
            };
            return (HarnessAuthState::Unknown, detail, Vec::new());
        }
    };

    let text = format!(
        "{}\n{}",
        output.stdout_text().to_ascii_lowercase(),
        output.stderr_text().to_ascii_lowercase()
    );
    let missing_marker = text.contains("not logged in")
        || text.contains("not authenticated")
        || text.contains("no credentials")
        || text.contains("0 credentials")
        || text.contains("signed out");
    if missing_marker {
        return (
            HarnessAuthState::Missing,
            "No stored sign-in was reported; Connect opens the harness sign-in in a terminal."
                .to_owned(),
            Vec::new(),
        );
    }
    let configured = match manifest.binary.as_str() {
        // `opencode auth list` prints one bullet per stored provider.
        "opencode" => output.success() && text.contains('●'),
        // These status commands exit zero only for a stored sign-in and print a marker.
        "claude" | "codex" => output.success(),
        _ => false,
    };
    if configured {
        let providers = if manifest.binary == "opencode" {
            parse_auth_list_providers(&output.stdout_text())
        } else {
            Vec::new()
        };
        (
            HarnessAuthState::Configured,
            "A stored sign-in was reported. No key or token value was read.".to_owned(),
            providers,
        )
    } else {
        (
            HarnessAuthState::Unknown,
            "The sign-in status could not be proven non-interactively; Connect opens the \
             harness sign-in in a terminal."
                .to_owned(),
            Vec::new(),
        )
    }
}

/// Parses the provider names out of `opencode auth list`: one `●  <Provider> <type>` bullet
/// per stored sign-in. ANSI escapes are dropped; the trailing credential-type word is
/// dropped; names are capped. No key or token value is ever in this output.
#[must_use]
pub fn parse_auth_list_providers(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((_, rest)) = line.split_once('●') else {
            continue;
        };
        let mut cleaned = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                for next in chars.by_ref() {
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else if !c.is_control() {
                cleaned.push(c);
            }
        }
        let mut words: Vec<&str> = cleaned.split_whitespace().collect();
        if words.len() > 1
            && matches!(
                words[words.len() - 1].to_ascii_lowercase().as_str(),
                "oauth" | "api" | "wellknown" | "key" | "env"
            )
        {
            words.pop();
        }
        let name: String = words.join(" ").chars().take(60).collect();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The only auth checks StackSpirit runs on its own. Every one prints provider names or
/// a logged-in marker; none prints a key, token or password.
fn safe_auth_probe_argv(manifest: &HarnessManifest) -> Option<Vec<String>> {
    match manifest.binary.as_str() {
        "opencode" => Some(vec![
            manifest.binary.clone(),
            "auth".to_owned(),
            "list".to_owned(),
        ]),
        "claude" => Some(vec![
            manifest.binary.clone(),
            "auth".to_owned(),
            "status".to_owned(),
        ]),
        "codex" => Some(vec![
            manifest.binary.clone(),
            "login".to_owned(),
            "status".to_owned(),
        ]),
        _ => None,
    }
}

fn first_safe_line(output: &CommandOutput) -> Option<String> {
    let text = if output.stdout.iter().any(|byte| !byte.is_ascii_whitespace()) {
        output.stdout_text()
    } else {
        output.stderr_text()
    };
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let cleaned: String = line.chars().filter(|c| !c.is_control()).collect();
    let redacted = crate::error::redact(&cleaned);
    Some(redacted.chars().take(120).collect())
}

async fn run_argv(
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
    argv: &[String],
    timeout: Duration,
) -> Result<CommandOutput, SpiritError> {
    let Some(program) = argv.first() else {
        return Err(SpiritError::invalid_input("argv", "must not be empty"));
    };
    match target {
        HarnessProbeTarget::Local => {
            let spec = CommandSpec::new(program.clone(), argv[1..].to_vec()).with_timeout(timeout);
            runner.run(&spec).await
        }
        HarnessProbeTarget::HomeVps {
            target: destination,
            options,
        } => {
            // A non-login SSH shell lacks the user-local install directories, so probe
            // through the same PATH-extending wrapper the engine uses.
            let wrapped = crate::ssh::with_user_bin_path(argv);
            SshRemote::new(runner, destination.clone(), options.clone())
                .run_with_timeout(&wrapped, timeout)
                .await
        }
    }
}

/// One automatic temporary loopback forward.
#[derive(Debug, Clone)]
pub struct LoopbackForwardPlan {
    /// The forwarded port. The local and remote sides use the same number.
    pub port: u16,
    /// The exact local `ssh` argv to spawn.
    pub spec: CommandSpec,
}

impl LoopbackForwardPlan {
    /// Returns the local bind address string, for example `127.0.0.1:1455`.
    #[must_use]
    pub fn local_address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// Returns the `-L` argument value.
    #[must_use]
    pub fn forward_argument(&self) -> String {
        format!("127.0.0.1:{port}:127.0.0.1:{port}", port = self.port)
    }
}

/// Builds `ssh -N -L 127.0.0.1:<port>:127.0.0.1:<port> ...` with the same strict host
/// key, identity and timeout options as every other remote read.
pub fn loopback_forward_plan(
    target: &SshTarget,
    options: &SshOptions,
    port: u16,
) -> Result<LoopbackForwardPlan, SpiritError> {
    target.validate()?;
    if port == 0 {
        return Err(SpiritError::invalid_input(
            "oauth_callback_port",
            "must be 1-65535",
        ));
    }
    let mut args = vec![
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
        "-o".to_owned(),
        format!("UserKnownHostsFile={}", options.known_hosts.display()),
        "-o".to_owned(),
        format!("ConnectTimeout={}", options.connect_timeout_secs),
        "-o".to_owned(),
        format!("ServerAliveInterval={}", options.server_alive_interval_secs),
        "-o".to_owned(),
        format!("ServerAliveCountMax={}", options.server_alive_count_max),
        "-o".to_owned(),
        "ExitOnForwardFailure=yes".to_owned(),
    ];
    if let Some(identity_file) = &options.identity_file {
        args.push("-i".to_owned());
        args.push(identity_file.display().to_string());
        args.push("-o".to_owned());
        args.push("IdentitiesOnly=yes".to_owned());
    }
    args.push("-N".to_owned());
    args.push("-L".to_owned());
    args.push(format!("127.0.0.1:{port}:127.0.0.1:{port}"));
    args.push("-p".to_owned());
    args.push(target.port.to_string());
    args.push("--".to_owned());
    args.push(target.destination());
    let spec = CommandSpec::new("ssh", args).with_timeout(FORWARD_TIMEOUT);
    Ok(LoopbackForwardPlan { port, spec })
}

/// A display-safe projection of a connect plan. It carries no local path, known_hosts
/// path, identity path or command line internals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectPlanView {
    /// The install command to show when the binary is missing.
    pub install_command: Option<String>,
    /// The shell-free sign-in command to run, when one exists.
    pub auth_command: Option<String>,
    /// True when connecting from the Home VPS opens a loopback forward.
    pub requires_loopback_forward: bool,
    /// The forwarded OAuth callback port.
    pub forward_port: Option<u16>,
}

/// A probe plus the path-free connect plan shown in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessProbeReport {
    /// Probe result.
    pub probe: HarnessProbe,
    /// Connect plan projection.
    pub plan: HarnessConnectPlanView,
}

/// The full host-side plan. The command specs are never serialized to the renderer.
#[derive(Debug, Clone)]
pub struct HarnessConnectPlan {
    /// Manifest being connected.
    pub manifest: HarnessManifest,
    /// Probe destination.
    pub target: HarnessTargetKind,
    /// Probe that preceded this plan.
    pub probe: HarnessProbe,
    /// Install hint when the binary is missing.
    pub install_command: Option<String>,
    /// Sign-in argv when one is runnable.
    pub auth_argv: Option<Vec<String>>,
    /// Sign-in command as displayed to the owner.
    pub auth_command: Option<String>,
    /// Exact local `ssh` or direct command to spawn for sign-in.
    pub auth_spec: Option<CommandSpec>,
    /// The same sign-in as a PTY command for the embedded terminal: direct on this Mac,
    /// `ssh -tt` to the Home VPS. Carries the human's keystrokes, OAuth device codes and
    /// pasted keys; it is never captured or parsed.
    pub login_spec: Option<CommandSpec>,
    /// Automatic temporary loopback forward for a remote OAuth callback.
    pub forward: Option<LoopbackForwardPlan>,
}

impl HarnessConnectPlan {
    /// Returns the path-free view for the renderer.
    #[must_use]
    pub fn view(&self) -> HarnessConnectPlanView {
        HarnessConnectPlanView {
            install_command: self.install_command.clone(),
            auth_command: self.auth_command.clone(),
            requires_loopback_forward: self.forward.is_some(),
            forward_port: self.forward.as_ref().map(|forward| forward.port),
        }
    }
}

/// Builds the connect plan for the same target that produced `probe`.
///
/// A missing binary never produces a sign-in command. A Home VPS harness with a
/// declared OAuth callback port gets the temporary loopback forward; a local harness
/// never does.
pub fn build_connect_plan(
    manifest: &HarnessManifest,
    target: &HarnessProbeTarget,
    probe: &HarnessProbe,
) -> Result<HarnessConnectPlan, SpiritError> {
    if probe.harness_id != manifest.id {
        return Err(SpiritError::invalid_input(
            "probe",
            "does not belong to this harness",
        ));
    }
    if probe.target != target.kind() {
        return Err(SpiritError::invalid_input(
            "probe",
            "does not belong to this target",
        ));
    }
    let install_command = if matches!(probe.binary, HarnessBinaryState::Missing) {
        Some(manifest.install_cmd.clone()).filter(|command| !command.trim().is_empty())
    } else {
        None
    };

    let mut auth_argv = None;
    let mut auth_command = None;
    let mut auth_spec = None;
    let mut login_spec = None;
    if matches!(probe.binary, HarnessBinaryState::Found) {
        if let Some(argv) = parse_auth_argv(&manifest.auth_cmd)? {
            let spec = match target {
                HarnessProbeTarget::Local => {
                    CommandSpec::new(argv[0].clone(), argv[1..].to_vec()).with_timeout(AUTH_TIMEOUT)
                }
                HarnessProbeTarget::HomeVps {
                    target: destination,
                    options,
                } => ssh_command(destination, options, &argv, AUTH_TIMEOUT)?,
            };
            login_spec = Some(match target {
                HarnessProbeTarget::Local => {
                    CommandSpec::new(argv[0].clone(), argv[1..].to_vec()).with_timeout(AUTH_TIMEOUT)
                }
                HarnessProbeTarget::HomeVps {
                    target: destination,
                    options,
                } => ssh_command_with_pty(destination, options, &argv, AUTH_TIMEOUT)?,
            });
            auth_command = Some(manifest.auth_cmd.trim().to_owned());
            auth_argv = Some(argv);
            auth_spec = Some(spec);
        }
    }

    let forward = match target {
        HarnessProbeTarget::HomeVps {
            target: destination,
            options,
        } if matches!(probe.binary, HarnessBinaryState::Found) && auth_spec.is_some() => manifest
            .oauth_callback_port
            .map(|port| loopback_forward_plan(destination, options, port))
            .transpose()?,
        _ => None,
    };

    Ok(HarnessConnectPlan {
        manifest: manifest.clone(),
        target: target.kind(),
        probe: probe.clone(),
        install_command,
        auth_argv,
        auth_command,
        auth_spec,
        login_spec,
        forward,
    })
}

/// Turns the exit of the embedded-terminal login into a typed result.
///
/// Exit `0` is only *a* success signal: callers must still re-probe and show `connected`
/// only when the probe proves it. Any other exit, or a terminal killed without a code,
/// is a typed `refused` error that never marks a provider connected.
///
/// # Errors
/// `refused` for a non-zero or unknown exit status.
pub fn classify_login_exit(manifest_name: &str, exit_code: Option<i32>) -> Result<(), SpiritError> {
    match exit_code {
        Some(0) => Ok(()),
        Some(code) => Err(SpiritError::new(
            SpiritErrorCode::Refused,
            format!("{manifest_name} sign-in exited with status {code}"),
        )
        .with_hint("Press Connect to try again; the sign-in output stays in the terminal.")),
        None => Err(SpiritError::new(
            SpiritErrorCode::Refused,
            format!("{manifest_name} sign-in ended without an exit status"),
        )
        .with_hint("The terminal was closed before the sign-in finished. Press Connect to retry.")),
    }
}

/// Parses a manifest `auth_cmd` into a shell-free argv.
///
/// Quotes and shell control operators are rejected rather than interpreted. An empty
/// command means the harness signs in inside its own terminal.
pub fn parse_auth_argv(auth_cmd: &str) -> Result<Option<Vec<String>>, SpiritError> {
    let trimmed = auth_cmd.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                ';' | '|' | '&' | '$' | '`' | '>' | '<' | '\'' | '"' | '\\' | '(' | ')'
            )
    }) {
        return Err(SpiritError::invalid_input(
            "auth_cmd",
            "must be a shell-free command line without quotes or operators",
        ));
    }
    let argv: Vec<String> = trimmed.split_whitespace().map(str::to_owned).collect();
    if argv.is_empty() {
        return Ok(None);
    }
    let program = &argv[0];
    let first = program.chars().next().unwrap_or(' ');
    if first == '-'
        || !program
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-' | '/'))
    {
        return Err(SpiritError::invalid_input(
            "auth_cmd",
            "must start with an executable name or absolute path",
        ));
    }
    Ok(Some(argv))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harnesses::manifest::builtin_harnesses;
    use crate::ssh::FakeCommandRunner;

    fn manifest(id: &str) -> HarnessManifest {
        builtin_harnesses()
            .into_iter()
            .find(|m| m.id == id)
            .unwrap()
    }

    /// A runner whose commands never finish.
    struct HangRunner;

    #[async_trait::async_trait]
    impl CommandRunner for HangRunner {
        async fn run(&self, _spec: &CommandSpec) -> Result<CommandOutput, SpiritError> {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(CommandOutput::ok(""))
        }
    }

    fn missing_runner() -> Arc<dyn CommandRunner> {
        Arc::new(FakeCommandRunner::new(vec![CommandOutput::fail(
            127,
            "not found",
        )]))
    }

    fn engine(providers: &[&str], healthy: bool) -> BundledEngineSnapshot {
        BundledEngineSnapshot {
            healthy,
            connected_providers: providers.iter().map(|p| (*p).to_owned()).collect(),
        }
    }

    #[tokio::test]
    async fn bundled_opencode_is_ready_with_a_connected_provider() {
        let probe = probe_harness_with_bundled(
            &manifest("opencode"),
            &HarnessProbeTarget::Local,
            missing_runner(),
            Some(&engine(&["DeepSeek"], true)),
        )
        .await;
        assert_eq!(probe.status, HarnessCardStatus::Ready);
        assert!(probe.bundled && probe.ready());
        assert_eq!(probe.binary, HarnessBinaryState::Found);
        assert_eq!(probe.auth_providers, vec!["DeepSeek"]);
        assert!(probe.warnings.iter().all(|w| !w.contains("not installed")));
    }

    #[tokio::test]
    async fn bundled_opencode_without_a_provider_needs_signin_not_install() {
        let probe = probe_harness_with_bundled(
            &manifest("opencode"),
            &HarnessProbeTarget::Local,
            missing_runner(),
            Some(&engine(&[], true)),
        )
        .await;
        assert_eq!(probe.status, HarnessCardStatus::InstalledNeedsSignin);
    }

    #[tokio::test]
    async fn bundled_state_never_applies_to_an_unhealthy_engine_or_other_harnesses() {
        let unhealthy = probe_harness_with_bundled(
            &manifest("opencode"),
            &HarnessProbeTarget::Local,
            missing_runner(),
            Some(&engine(&["DeepSeek"], false)),
        )
        .await;
        assert_eq!(unhealthy.status, HarnessCardStatus::NotInstalled);
        let other = probe_harness_with_bundled(
            &manifest("codex"),
            &HarnessProbeTarget::Local,
            missing_runner(),
            Some(&engine(&["DeepSeek"], true)),
        )
        .await;
        assert_eq!(other.status, HarnessCardStatus::NotInstalled);
        assert!(!other.bundled);
    }

    #[tokio::test]
    async fn a_hung_probe_resolves_within_its_deadline() {
        let started = std::time::Instant::now();
        let probe = probe_harness_bounded(
            &manifest("claude-code"),
            &HarnessProbeTarget::Local,
            Arc::new(HangRunner),
            None,
            Duration::from_millis(80),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(probe.status, HarnessCardStatus::NotInstalled);
        assert!(probe.warnings.iter().any(|w| w.contains("timed out")));
    }

    #[tokio::test]
    async fn a_hung_probe_still_reports_bundled_ready() {
        let probe = probe_harness_bounded(
            &manifest("opencode"),
            &HarnessProbeTarget::Local,
            Arc::new(HangRunner),
            Some(&engine(&["OpenCode Free"], true)),
            Duration::from_millis(80),
        )
        .await;
        assert_eq!(probe.status, HarnessCardStatus::Ready);
    }

    #[tokio::test]
    async fn unproven_signin_is_installed_needs_signin() {
        let runner = Arc::new(FakeCommandRunner::new(vec![
            CommandOutput::ok("1.0.0\n"),
            CommandOutput::ok("nothing recognisable\n"),
        ]));
        let probe = probe_harness(&manifest("opencode"), &HarnessProbeTarget::Local, runner).await;
        assert_eq!(probe.status, HarnessCardStatus::InstalledNeedsSignin);
    }

    #[tokio::test]
    async fn home_probe_extends_path_for_user_local_installs() {
        let target = SshTarget::new("owner", "192.0.2.10", 22).unwrap();
        let options = SshOptions::new("/tmp/known_hosts");
        let runner = Arc::new(FakeCommandRunner::new(vec![CommandOutput::fail(127, "")]));
        let probe = probe_harness(
            &manifest("opencode"),
            &HarnessProbeTarget::HomeVps { target, options },
            runner.clone(),
        )
        .await;
        assert_eq!(probe.status, HarnessCardStatus::NotInstalled);
        let call = runner.last_call().unwrap().args.join(" ");
        assert!(
            call.contains(".local/bin")
                && call.contains(".cargo/bin")
                && call.contains("/opt/homebrew/bin")
        );
    }

    #[test]
    fn capability_badges_and_popularity_order() {
        assert_eq!(
            HarnessCapability::from_surface(HarnessSurface::OrchestratorAndWorkers).badge(),
            "Orchestrator + Workers"
        );
        assert_eq!(
            HarnessCapability::from_surface(HarnessSurface::WorkersOnlyTerminal).badge(),
            "Workers"
        );
        let ranks: Vec<u32> = [
            "claude-code",
            "codex",
            "cursor",
            "antigravity",
            "opencode",
            "gemini-cli",
            "grok-build",
        ]
        .iter()
        .map(|id| harness_popularity_rank(id))
        .collect();
        assert_eq!(ranks, vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(harness_popularity_rank("cursor-cli"), 2);
        assert_eq!(harness_popularity_rank("my-custom"), 7);
    }

    #[test]
    fn auth_argv_is_shell_free() {
        assert_eq!(
            parse_auth_argv("claude auth login").unwrap(),
            Some(vec![
                "claude".to_owned(),
                "auth".to_owned(),
                "login".to_owned()
            ])
        );
        assert_eq!(parse_auth_argv("  ").unwrap(), None);
        for bad in [
            "claude auth login; rm -rf /",
            "claude auth login && echo done",
            "claude auth login | tee log",
            "claude \"auth\" login",
            "-bad",
        ] {
            assert!(parse_auth_argv(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn auth_list_names_are_parsed_without_credential_types() {
        let text = "Credentials\n\u{1b}[90m●\u{1b}[0m  OpenAI oauth\n●  Anthropic api\n●  Anthropic api\n●  OpenRouter\n";
        assert_eq!(
            parse_auth_list_providers(text),
            vec!["OpenAI", "Anthropic", "OpenRouter"]
        );
        assert!(parse_auth_list_providers("0 credentials").is_empty());
    }

    #[test]
    fn login_exit_is_typed() {
        assert!(classify_login_exit("OpenCode", Some(0)).is_ok());
        let failed = classify_login_exit("OpenCode", Some(1)).unwrap_err();
        assert_eq!(failed.code, SpiritErrorCode::Refused);
        assert!(failed.message.contains("status 1"));
        assert!(classify_login_exit("OpenCode", None).is_err());
    }

    #[test]
    fn forward_argument_is_a_same_port_loopback() {
        let target = SshTarget::new("owner", "192.0.2.10", 22).unwrap();
        let options = SshOptions::new("/tmp/known_hosts");
        let plan = loopback_forward_plan(&target, &options, 1455).unwrap();
        assert_eq!(plan.forward_argument(), "127.0.0.1:1455:127.0.0.1:1455");
        assert!(plan.spec.args.iter().any(|arg| arg == "-N"));
        assert!(plan.spec.args.iter().any(|arg| arg == "-L"));
        assert!(
            plan.spec
                .args
                .iter()
                .any(|arg| arg == "127.0.0.1:1455:127.0.0.1:1455")
        );
        assert!(plan.spec.args.iter().any(|arg| arg == "owner@192.0.2.10"));
        assert!(
            plan.spec
                .args
                .iter()
                .any(|arg| arg == "ExitOnForwardFailure=yes")
        );
    }
}
