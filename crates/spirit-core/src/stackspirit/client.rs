//! The `StackspiritClient` boundary and its SSH, fixture and mock implementations.
//!
//! The trait is the only way core reads StackSpirit. It performs no caching and no optimistic
//! mutation: every write returns StackSpirit's own object and the caller refreshes afterwards.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use zeroize::Zeroizing;

use crate::error::{SpiritError, SpiritErrorCode, code_for_exit};
use crate::ssh::command::{CommandOutput, INITIAL_TIMEOUT, READ_TIMEOUT, WRITE_TIMEOUT};
use crate::ssh::{CommandRunner, SshOptions, SshRemote, SshTarget};
use crate::stackspirit::asif::{AsifExport, AsifExportOptions, AsifImportOptions, AsifPackage};
use crate::stackspirit::brain::{
    BRAIN_GLOBAL_SCOPE, BRAIN_MODEL_LOCAL_ONLY, BrainGraphView, BrainModelView, BrainRecallView,
    BrainReflectView, BrainSidecarView, BrainSnapshotView, BrainStatusView, parse_brain_graph,
    parse_brain_install, parse_brain_model, parse_brain_model_set, parse_brain_recall,
    parse_brain_reflect, parse_brain_snapshot, parse_brain_status, validate_brain_model,
    validate_brain_query, validate_brain_scope,
};
use crate::stackspirit::headroom::{HeadroomStatusView, parse_headroom_status};
use crate::stackspirit::history::{
    GcReportView, HISTORY_GC_OLDER_THAN, HistoryJobView, parse_gc_report, parse_history_jobs,
    validate_history_project,
};
use crate::stackspirit::local::SurfacePairing;
use crate::stackspirit::project::{
    ProjectAddOutcome, ProjectAddRequest, ProjectSource, parse_project_bootstrap,
};
use crate::stackspirit::secret::{
    SecretListView, SecretRemoveOutcome, SecretSetOutcome, SecretSetRequest, parse_secret_list,
    parse_secret_remove, parse_secret_set, validate_secret_name,
};
use crate::wire::enums::{OrchestratorApp, TargetMode};
use crate::wire::ids::{InboxId, JobId, NodeName, ProjectName, SessionId};
use crate::wire::parse_error_document;
use crate::wire::{
    AsifExportSummary, AsifImportResponse, CapacityReportDoc, CapacityTarget, FleetQueueRow,
    FleetStatus, InboxItem, JobAction, NodeCard, OrchestratorCard, OrchestratorNewRequest,
    SetTargetInput, SurfaceEntry, SurfacePairOutput, SurfacePairRequest, SurfaceRevokeResult,
    SurfaceRotateRequest, SurfaceRotateResult, WireWarning, ensure_surface_id,
    parse_capacity_report, parse_fleet_inbox, parse_fleet_queue, parse_fleet_status,
};

/// DB-aligned context telemetry of one Universal Session (`stackspirit session telemetry`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionTelemetry {
    /// Tokens currently in the context window.
    #[serde(default)]
    pub context_used: Option<u64>,
    /// The model's context window.
    #[serde(default)]
    pub context_limit: Option<u64>,
    /// Context fill, percent.
    #[serde(default)]
    pub usage_percent: Option<f64>,
    /// Prompt-cache hit share, percent.
    #[serde(default)]
    pub cache_hit_percent: Option<f64>,
    /// Cumulative cost in USD.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// The surface that reported the reading.
    #[serde(default)]
    pub surface_id: Option<String>,
    /// RFC 3339 time of the last update.
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Builds `session telemetry <id> --context-used ... [--context-limit ...]` argv (after the
/// base flags). Fails on an invalid session id.
pub fn session_telemetry_set_args(
    session_id: &str,
    telemetry: &SessionTelemetry,
) -> Result<Vec<String>, SpiritError> {
    SessionId::parse(session_id)?;
    let mut argv = vec![
        "--json".to_owned(),
        "session".to_owned(),
        "telemetry".to_owned(),
        session_id.to_owned(),
    ];
    if let Some(used) = telemetry.context_used {
        argv.extend(["--context-used".to_owned(), used.to_string()]);
    }
    if let Some(limit) = telemetry.context_limit {
        argv.extend(["--context-limit".to_owned(), limit.to_string()]);
    }
    if let Some(hit) = telemetry.cache_hit_percent {
        argv.extend(["--cache-hit".to_owned(), hit.to_string()]);
    }
    if let Some(cost) = telemetry.cost_usd {
        argv.extend(["--cost-usd".to_owned(), cost.to_string()]);
    }
    if let Some(surface) = telemetry.surface_id.as_deref() {
        ensure_surface_id(surface)?;
        argv.extend(["--surface".to_owned(), surface.to_owned()]);
    }
    Ok(argv)
}

/// A successful `stackspirit --version` probe.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StackspiritProbe {
    /// Version string, safe token only.
    pub version: String,
    /// Round-trip latency in milliseconds.
    pub latency_ms: u64,
    /// Whether this build understands the version's JSON contract. This is not gate
    /// evidence; gates use capability probes.
    pub protocol_compatible: bool,
}

/// The read/write boundary used by the connection manager, service and UI adapters.
#[async_trait]
pub trait StackspiritClient: Send + Sync {
    /// Reads `stackspirit --version`.
    async fn probe(&self) -> Result<StackspiritProbe, SpiritError>;
    /// Reads and parses `stackspirit --json fleet status` with the normal read timeout.
    ///
    /// This is the method every poll uses. The initial connect read uses
    /// [`Self::fleet_status_initial`] instead.
    async fn fleet_status(&self) -> Result<FleetStatus, SpiritError>;
    /// Reads `stackspirit --json fleet status` with the longer initial-connect timeout.
    ///
    /// The default delegates to [`Self::fleet_status`] so clients that do not
    /// distinguish the two calls keep working; the live SSH client allows 60 s only
    /// here and 20 s for every later poll.
    async fn fleet_status_initial(&self) -> Result<FleetStatus, SpiritError> {
        self.fleet_status().await
    }
    /// Reads and parses `stackspirit --json capacity report`.
    async fn capacity_report(&self) -> Result<CapacityReportDoc, SpiritError>;
    /// Reads and parses `stackspirit --json fleet queue`.
    async fn fleet_queue(&self) -> Result<Vec<FleetQueueRow>, SpiritError>;
    /// Reads and parses `stackspirit --json fleet inbox [--all]`.
    async fn fleet_inbox(&self, all: bool) -> Result<Vec<InboxItem>, SpiritError>;
    /// Runs `stackspirit --project <p> --json job <action> <job>`; park requires a reason.
    async fn job_action(
        &self,
        project: &str,
        job: &str,
        action: JobAction,
        reason: Option<&str>,
    ) -> Result<(), SpiritError>;
    /// Runs `stackspirit --project <p> --json job set-executor <job> <executor>`.
    ///
    /// The default refuses so clients that cannot write to StackSpirit never pretend to.
    async fn set_job_executor(
        &self,
        _project: &str,
        _job: &str,
        _executor: &str,
    ) -> Result<(), SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "Changing a job's model is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that supports `job set-executor`."))
    }
    /// Runs `stackspirit --json brain --scope <scope> status` on the Home gateway.
    async fn brain_status(&self, _scope: &str) -> Result<BrainStatusView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain --scope <scope> snapshot`.
    async fn brain_snapshot(&self, _scope: &str) -> Result<BrainSnapshotView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain --scope <scope> recall <query>`.
    async fn brain_recall(
        &self,
        _scope: &str,
        _query: &str,
    ) -> Result<BrainRecallView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain --scope <scope> graph [--query <text>]`.
    async fn brain_graph(
        &self,
        _scope: &str,
        _query: Option<&str>,
    ) -> Result<BrainGraphView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain --scope <scope> reflect`.
    async fn brain_reflect(&self, _scope: &str) -> Result<BrainReflectView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain model show`: the saved Brain / Hindsight model choice.
    async fn brain_model(&self) -> Result<BrainModelView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain model set <provider/model>` or `model local-only`.
    async fn brain_model_set(&self, _model: &str) -> Result<BrainModelView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json brain --scope <scope> install` (Hindsight sidecar).
    async fn brain_install(&self, _scope: &str) -> Result<BrainSidecarView, SpiritError> {
        Err(brain_unavailable())
    }
    /// Runs `stackspirit --json headroom status`.
    async fn headroom_status(&self) -> Result<HeadroomStatusView, SpiritError> {
        Err(headroom_unavailable())
    }
    /// Runs `stackspirit --json headroom enable|disable`.
    async fn headroom_toggle(&self, _enabled: bool) -> Result<HeadroomStatusView, SpiritError> {
        Err(headroom_unavailable())
    }
    /// Runs `stackspirit --json headroom install` (`uv tool install headroom-ai`).
    async fn headroom_install(&self) -> Result<HeadroomStatusView, SpiritError> {
        Err(headroom_unavailable())
    }
    /// Runs `stackspirit --project <p> --json job ls --all` and keeps the historic jobs.
    async fn project_history(&self, _project: &str) -> Result<Vec<HistoryJobView>, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "Loading job history is unavailable for this client",
        ))
    }
    /// Runs `stackspirit --project <p> --json gc --older-than 1d` (preview) or the same with
    /// `--apply`. Every class StackSpirit marks eligible is reported, so the preview matches
    /// what an apply removes.
    async fn project_gc(&self, _project: &str, _apply: bool) -> Result<GcReportView, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "History clean-up is unavailable for this client",
        ))
    }
    /// Runs `stackspirit [--project <p>] --json inbox answer <id> <answer>`.
    async fn answer_inbox(
        &self,
        project: Option<&str>,
        id: &str,
        answer: &str,
    ) -> Result<InboxItem, SpiritError>;
    /// Runs `stackspirit [--project <p>] --json inbox dismiss <id>`; the only way to clear a
    /// `notice`, which cannot be answered. `None` uses the reserved `_node` project.
    async fn dismiss_inbox(
        &self,
        project: Option<&str>,
        id: &str,
    ) -> Result<InboxItem, SpiritError>;
    /// Runs `stackspirit --json capacity set ...`.
    async fn set_target(
        &self,
        target: u32,
        mode: TargetMode,
        override_: bool,
        reason: &str,
    ) -> Result<CapacityTarget, SpiritError>;

    /// Exports one session as a capped `.asif.zip` through the two-step remote temp path.
    ///
    /// The default refuses because a client that does not implement ASIF must not
    /// pretend to export. The live SSH client and the mock implement it.
    async fn asif_export(
        &self,
        _project: &str,
        _session: &str,
        _options: AsifExportOptions,
    ) -> Result<AsifExport, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "ASIF export is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the ASIF contract."))
    }

    /// Imports one local package by streaming it to `session import - --format asif`.
    ///
    /// The default refuses for the same reason as [`Self::asif_export`].
    async fn asif_import(
        &self,
        _project: &str,
        _package: &[u8],
        _options: AsifImportOptions,
    ) -> Result<AsifImportResponse, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "ASIF import is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the ASIF contract."))
    }

    /// Creates a pending home surface through `stackspirit surface pair`.
    ///
    /// The default refuses: a client that does not implement D6 must not pretend to
    /// mint a surface or a pairing code.
    async fn surface_pair(
        &self,
        _request: SurfacePairRequest,
    ) -> Result<SurfacePairing, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "surface pairing is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the D6 surface contract."))
    }

    /// Reads `stackspirit surface ls [--node <node>] --json`.
    async fn surface_list(&self, _node: Option<&str>) -> Result<Vec<SurfaceEntry>, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the surface read model is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the D6 surface contract."))
    }

    /// Rotates a surface token through `stackspirit surface rotate`.
    async fn surface_rotate(
        &self,
        _request: SurfaceRotateRequest,
    ) -> Result<SurfaceRotateResult, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "surface rotation is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the D6 surface contract."))
    }

    /// Revokes every token of a surface through `stackspirit surface revoke`.
    async fn surface_revoke(&self, _surface: &str) -> Result<SurfaceRevokeResult, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "surface revocation is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the D6 surface contract."))
    }

    /// Takes a session over for this surface through the hidden
    /// `stackspirit --json session takeover` command.
    ///
    /// The default refuses so a client that cannot take over never fakes ownership.
    async fn session_takeover(
        &self,
        _request: SessionTakeoverRequest,
    ) -> Result<SessionTakeoverResult, SpiritError> {
        Err(not_supported_takeover(
            "session takeover is unavailable for this client",
        ))
    }

    /// Best-effort `stackspirit --json session telemetry <id> ...` push of the live context
    /// reading. Never takes a surface lease.
    async fn session_telemetry_set(
        &self,
        _session_id: &str,
        _telemetry: &SessionTelemetry,
    ) -> Result<(), SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "session telemetry is not supported by this client",
        ))
    }

    /// Reads `stackspirit --json session telemetry <id>` (the stored reading, if any).
    async fn session_telemetry_get(
        &self,
        _session_id: &str,
    ) -> Result<Option<SessionTelemetry>, SpiritError> {
        Ok(None)
    }

    /// Reads `stackspirit --project <p> --json session tail <id> [--from N]` as a redacted,
    /// read-only view. `limit` is applied client-side (StackSpirit has no `--limit`).
    async fn session_tail(
        &self,
        _project: &str,
        _session_id: &str,
        _after_seq: Option<u64>,
        _limit: Option<u32>,
    ) -> Result<crate::stackspirit::client::session_tail::SessionTailView, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "session tail is unavailable for this client",
        ))
    }

    /// Reads `stackspirit orchestrator ls --json`.
    async fn orchestrator_list(&self) -> Result<Vec<OrchestratorCard>, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the orchestrator read model is unavailable for this client",
        )
        .with_hint(
            "Connect with a StackSpirit client that implements the D6 orchestrator contract.",
        ))
    }

    /// Materializes a local app host through `stackspirit orchestrator new --node ...`.
    async fn orchestrator_new(
        &self,
        _request: OrchestratorNewRequest,
    ) -> Result<OrchestratorCard, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "local orchestrator creation is unavailable for this client",
        )
        .with_hint(
            "Connect with a StackSpirit client that implements the D6 orchestrator contract.",
        ))
    }

    /// Stops a local app host through `stackspirit orchestrator stop`.
    async fn orchestrator_stop(&self, _name: &str) -> Result<OrchestratorCard, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "local orchestrator stop is unavailable for this client",
        )
        .with_hint(
            "Connect with a StackSpirit client that implements the D6 orchestrator contract.",
        ))
    }

    /// Resumes a local app host through `stackspirit orchestrator resume`.
    async fn orchestrator_resume(&self, _name: &str) -> Result<OrchestratorCard, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "local orchestrator resume is unavailable for this client",
        )
        .with_hint(
            "Connect with a StackSpirit client that implements the D6 orchestrator contract.",
        ))
    }

    /// Moves an orchestrator to another node (or home) through `stackspirit orchestrator move`.
    ///
    /// The default refuses so a client that cannot move never fakes a new location.
    async fn orchestrator_move(
        &self,
        _name: &str,
        _target: OrchestratorMoveTarget,
    ) -> Result<OrchestratorCard, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "local orchestrator move is unavailable for this client",
        )
        .with_hint(
            "Connect with a StackSpirit client that implements the D6 orchestrator contract.",
        ))
    }

    /// Adds a project in one step through `stackspirit project add`.
    ///
    /// The default refuses so a client that cannot add never fakes a project.
    async fn project_add(
        &self,
        _request: ProjectAddRequest,
    ) -> Result<ProjectAddOutcome, SpiritError> {
        Err(not_supported_project_add(
            "project add is unavailable for this client",
        ))
    }

    /// Reads one redacted `stackspirit node show --json` card.
    async fn node_card(
        &self,
        _project: Option<&str>,
        _node: &str,
    ) -> Result<NodeCard, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the node read model is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the node contract."))
    }

    /// Reads `stackspirit --json secret ls`.
    ///
    /// The read model contains names, the last four characters and timestamps only.
    /// The default refuses because a client without a server vault must not pretend to
    /// list one.
    async fn secret_list(&self) -> Result<SecretListView, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the server secret store is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the server secret store."))
    }

    /// Stores one secret through `stackspirit secret set NAME` and the hidden prompt.
    ///
    /// The default refuses before it touches the value, so a client that cannot drive
    /// the prompt can never echo it. The live SSH client implements the pty path.
    async fn secret_set(
        &self,
        _request: SecretSetRequest,
    ) -> Result<SecretSetOutcome, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the server secret store is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the server secret store."))
    }

    /// Removes one secret through `stackspirit --json secret rm NAME --yes`.
    ///
    /// The default refuses for the same reason as [`Self::secret_list`].
    async fn secret_remove(&self, _name: &str) -> Result<SecretRemoveOutcome, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the server secret store is unavailable for this client",
        )
        .with_hint("Connect with a StackSpirit client that implements the server secret store."))
    }

    /// Returns the non-fatal [`WireWarning`]s collected since the last drain.
    ///
    /// The live client records them so the raw-document drawer can show parse
    /// warnings even when tracing is off. Clients that do not parse wire documents
    /// return an empty list.
    fn take_warnings(&self) -> Vec<WireWarning> {
        Vec::new()
    }
}

/// The live client: system SSH running `stackspirit ... --json`.
#[derive(Debug, Clone)]
pub struct SshStackspiritClient {
    remote: SshRemote,
    home: Option<String>,
    warnings: Arc<Mutex<Vec<WireWarning>>>,
}

impl SshStackspiritClient {
    /// Builds a client for one host.
    #[must_use]
    pub fn new(
        runner: Arc<dyn CommandRunner>,
        target: SshTarget,
        options: SshOptions,
        home: Option<String>,
    ) -> Self {
        Self {
            remote: SshRemote::new(runner, target, options),
            home,
            warnings: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Returns the remote target.
    #[must_use]
    pub fn target(&self) -> &SshTarget {
        &self.remote.target
    }

    fn base_argv(&self) -> Vec<String> {
        let mut argv = vec![
            crate::ssh::command::engine_binary_for(&self.remote.target.destination()).to_owned(),
        ];
        if let Some(home) = &self.home {
            argv.push("--home".to_owned());
            argv.push(home.clone());
        }
        argv
    }

    async fn run(&self, argv: &[String], timeout: Duration) -> Result<CommandOutput, SpiritError> {
        self.remote.run_with_timeout(argv, timeout).await
    }

    /// Runs `stackspirit --json brain --scope <scope> <args...>` on the Home gateway.
    async fn run_brain(
        &self,
        scope: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<CommandOutput, SpiritError> {
        validate_brain_scope(scope)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["brain".to_owned(), "--scope".to_owned(), scope.to_owned()]);
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        let output = self.run(&argv, timeout).await?;
        self.check_output(output)
    }

    /// Runs `stackspirit --json headroom <action>` on the Home gateway.
    async fn run_headroom(
        &self,
        action: &str,
        timeout: Duration,
    ) -> Result<CommandOutput, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["headroom".to_owned(), action.to_owned()]);
        let output = self.run(&argv, timeout).await?;
        self.check_output(output)
    }

    fn record_warnings(&self, warnings: Vec<WireWarning>) {
        let mut sink = self
            .warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sink.extend(warnings);
    }

    fn check_output(&self, output: CommandOutput) -> Result<CommandOutput, SpiritError> {
        check_command_output(output)
    }

    async fn read_fleet_status(&self, timeout: Duration) -> Result<FleetStatus, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["fleet".to_owned(), "status".to_owned()]);
        let output = self.run(&argv, timeout).await?;
        let output = self.check_output(output)?;
        let parsed = parse_fleet_status(&output.stdout)?;
        self.record_warnings(parsed.warnings);
        Ok(parsed.value)
    }
}

/// Replaces every absolute home-side path token (`/x/y`, `~/x`) in a `project add`
/// error so the clone target or folder never crosses the bridge.
fn scrub_project_add_error(mut error: SpiritError) -> SpiritError {
    fn scrub(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let (token, tail) = rest.split_at(end);
            let core = token.trim_matches(|c: char| "\"'`()[]{}<>,;:.".contains(c));
            if core.starts_with('/') || core.starts_with("~/") || core == "~" {
                out.push_str(&token.replacen(core, "[remote-path]", 1));
            } else {
                out.push_str(token);
            }
            let ws = tail.len() - tail.trim_start().len();
            out.push_str(&tail[..ws]);
            rest = &tail[ws..];
        }
        out
    }
    error.message = scrub(&error.message);
    if let Some(hint) = &mut error.hint {
        *hint = scrub(hint);
    }
    error
}

fn first_line(input: &str) -> String {
    input
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

/// Maps one finished StackSpirit/SSH command to a typed error without retrying a conflict.
///
/// Exit 4 is authoritative: StackSpirit refreshes and lets the user decide, and never
/// mutates an import package to get past a conflict.
pub(crate) fn check_command_output(output: CommandOutput) -> Result<CommandOutput, SpiritError> {
    if output.success() {
        return Ok(output);
    }
    if let Ok(document) = parse_error_document(&output.stdout) {
        return Err(document.to_spirit_error(output.status));
    }
    let stderr = output.stderr_text();
    if output.status == 255 {
        if stderr.contains("Host key verification failed") {
            return Err(SpiritError::new(
                SpiritErrorCode::HostKeyMismatch,
                "host key verification failed",
            )
            .with_hint("Compare the fingerprint out of band and explicitly re-pin the host."));
        }
        if stderr.contains("Permission denied") || stderr.contains("Authentication failed") {
            return Err(
                SpiritError::new(SpiritErrorCode::SshAuth, "SSH authentication failed")
                    .with_hint("Check the SSH agent or the identity file path."),
            );
        }
        return Err(SpiritError::new(
            SpiritErrorCode::Remote,
            format!("SSH transport failed: {}", first_line(&stderr)),
        )
        .retryable());
    }
    let code = if output.status == 127 {
        SpiritErrorCode::StackspiritMissing
    } else {
        code_for_exit(output.status)
    };
    let detail = if stderr.is_empty() {
        format!("stackspirit exited {}", output.status)
    } else {
        format!(
            "stackspirit exited {}: {}",
            output.status,
            first_line(&stderr)
        )
    };
    let error = SpiritError::new(code, detail);
    let error = if matches!(
        code,
        SpiritErrorCode::InvalidInput | SpiritErrorCode::Refused | SpiritErrorCode::Conflict
    ) {
        error
    } else {
        error.retryable()
    };
    if code == SpiritErrorCode::StackspiritMissing {
        Err(error.with_hint("Install StackSpirit on the host, then re-probe."))
    } else {
        Err(error)
    }
}

/// Maps one finished secret command without ever embedding raw stderr.
///
/// `check_command_output` includes the first stderr line for general commands. A secret
/// command's stderr can carry a pty transcript, so this variant classifies the failure
/// and keeps only a typed message. A missing secret maps to the typed not-found code.
fn check_secret_output(
    output: CommandOutput,
    name: Option<&str>,
) -> Result<CommandOutput, SpiritError> {
    if output.success() {
        return Ok(output);
    }
    if output.status == 255 {
        let stderr = output.stderr_text();
        if stderr.contains("Host key verification failed") {
            return Err(SpiritError::new(
                SpiritErrorCode::HostKeyMismatch,
                "host key verification failed",
            )
            .with_hint("Compare the fingerprint out of band and explicitly re-pin the host."));
        }
        if stderr.contains("Permission denied") || stderr.contains("Authentication failed") {
            return Err(
                SpiritError::new(SpiritErrorCode::SshAuth, "SSH authentication failed")
                    .with_hint("Check the SSH agent or the identity file path."),
            );
        }
        return Err(
            SpiritError::new(SpiritErrorCode::Remote, "SSH transport failed")
                .retryable()
                .with_hint("Check the SSH connection and retry."),
        );
    }
    let code = if output.status == 127 {
        SpiritErrorCode::StackspiritMissing
    } else {
        code_for_exit(output.status)
    };
    let error = match code {
        SpiritErrorCode::NotFound => match name {
            Some(name) => SpiritError::not_found(&format!("secret {name}")),
            None => SpiritError::not_found("secret"),
        },
        SpiritErrorCode::InvalidInput => SpiritError::new(
            code,
            "StackSpirit rejected the secret request",
        )
        .with_hint("Use an uppercase name such as OPENAI_API_KEY."),
        SpiritErrorCode::Refused => SpiritError::new(
            code,
            "StackSpirit refused the secret operation",
        )
        .with_hint(
            "The remote StackSpirit needs a terminal for the hidden prompt; check the server's SSH pty policy.",
        ),
        SpiritErrorCode::StackspiritMissing => SpiritError::new(
            code,
            "stackspirit is not installed on the host",
        )
        .with_hint("Install StackSpirit on the host, then re-probe."),
        _ => SpiritError::new(code, format!("stackspirit secret exited {}", output.status)),
    };
    if matches!(
        code,
        SpiritErrorCode::InvalidInput
            | SpiritErrorCode::NotFound
            | SpiritErrorCode::Refused
            | SpiritErrorCode::Conflict
            | SpiritErrorCode::StackspiritMissing
    ) {
        Err(error)
    } else {
        Err(error.retryable())
    }
}

/// True when StackSpirit rejected the command itself rather than the takeover.
fn takeover_unsupported(output: &CommandOutput) -> bool {
    if output.status == 127 {
        return true;
    }
    let text = format!(
        "{}\n{}",
        output.stderr_text(),
        String::from_utf8_lossy(&output.stdout)
    )
    .to_lowercase();
    text.contains("unrecognized subcommand")
        || text.contains("unknown command")
        || text.contains("unknown subcommand")
        || text.contains("unexpected argument")
        || text.contains("unsupported_command")
        || text.contains("unsupported command")
}

fn not_supported_takeover(detail: &str) -> SpiritError {
    SpiritError::new(SpiritErrorCode::Gate, format!("not_supported: {detail}"))
        .with_hint("Update StackSpirit to 0.5.1 or newer. The banner stays read-only.")
}

fn not_supported_move(detail: &str) -> SpiritError {
    SpiritError::new(SpiritErrorCode::Gate, format!("not_supported: {detail}"))
        .with_hint("Update StackSpirit to 0.5.1 or newer. The orchestrator stays where it is.")
}

fn not_supported_project_add(detail: &str) -> SpiritError {
    SpiritError::new(SpiritErrorCode::Gate, format!("not_supported: {detail}"))
        .with_hint("Update StackSpirit to 0.5.1 or newer. No project was created.")
}

/// Where `stackspirit orchestrator move` puts an orchestrator.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum OrchestratorMoveTarget {
    /// Back to the home host (`--home`).
    Home,
    /// Onto a registered node (`--node <node>`).
    Node {
        /// Target node name.
        node: String,
    },
}

/// One takeover request. The surface kind and holder are fixed by StackSpirit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTakeoverRequest {
    /// Session id or unique prefix.
    pub session: String,
    /// Node this StackSpirit surface runs on, resolved by the host, never the renderer.
    pub node: String,
    /// Friendly surface label, for example `StackSpirit · macbook`.
    pub label: Option<String>,
    /// Project the session belongs to. StackSpirit needs project context when the command
    /// runs from the SSH login home, so the host derives it from the fleet view and
    /// uses the reserved `_node` project for a project-less session.
    pub project: String,
}

impl SessionTakeoverRequest {
    /// Validates every value that reaches argv.
    pub fn validate(&self) -> Result<(), SpiritError> {
        SessionId::parse(&self.session)?;
        NodeName::parse(&self.node)?;
        ProjectName::parse(&self.project)?;
        if let Some(label) = &self.label {
            if label.is_empty() || label.len() > 80 || label.chars().any(char::is_control) {
                return Err(SpiritError::new(
                    SpiritErrorCode::InvalidInput,
                    "the surface label must be 1-80 printable characters",
                ));
            }
        }
        Ok(())
    }
}

/// The path-free result of a takeover.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionTakeoverResult {
    /// Session now owned by StackSpirit.
    pub session_id: String,
    /// The previous owner as StackSpirit reported it, when there was one.
    pub previous: Option<String>,
}

/// Hindsight reflection can take a while on a cold sidecar.
const BRAIN_REFLECT_TIMEOUT: Duration = Duration::from_secs(120);
/// `uv tool install hindsight-embed` downloads the sidecar.
const BRAIN_INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

fn brain_unavailable() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Gate,
        "The Shared Brain is unavailable for this client",
    )
}

fn mock_headroom(installed: bool, enabled: bool) -> HeadroomStatusView {
    HeadroomStatusView {
        enabled,
        installed,
        healthy: installed && enabled,
        mode: "cache".to_owned(),
        tokens_saved: 0,
        compression_ratio: None,
        compressors: vec!["SmartCrusher".to_owned(), "CodeCompressor".to_owned()],
        routing: installed && enabled,
    }
}

fn headroom_unavailable() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Gate,
        "Headroom is unavailable for this client",
    )
}

fn push_json(argv: &mut Vec<String>) {
    argv.push("--json".to_owned());
}

fn orchestrator_app_arg(app: &OrchestratorApp) -> Result<&'static str, SpiritError> {
    match app {
        OrchestratorApp::Opencode => Ok("opencode"),
        OrchestratorApp::ClaudeCode => Ok("claude-code"),
        OrchestratorApp::Chat => Ok("chat"),
        OrchestratorApp::Unknown(raw) => Err(SpiritError::invalid_input(
            "orchestrator app",
            format!("unknown app {raw:?}"),
        )),
    }
}

/// Validates the user-visible park reason before it reaches `stackspirit job park --reason`.
/// Validates an executor string destined for argv: one non-empty token, no option-like
/// prefix, no whitespace or control characters.
pub fn validated_executor(executor: &str) -> Result<&str, SpiritError> {
    let trimmed = executor.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(SpiritError::invalid_input(
            "executor",
            "must be one token of 1-200 characters without whitespace, controls or a leading dash",
        ));
    }
    Ok(trimmed)
}

fn validated_park_reason(reason: Option<&str>) -> Result<&str, SpiritError> {
    let trimmed = reason
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SpiritError::invalid_input("reason", "is required when parking a job"))?;
    if trimmed.chars().count() > 200 {
        return Err(SpiritError::invalid_input(
            "reason",
            "must be at most 200 characters",
        ));
    }
    if trimmed.contains('\u{0}') {
        return Err(SpiritError::invalid_input(
            "reason",
            "must not contain a NUL byte",
        ));
    }
    Ok(trimmed)
}

#[async_trait]
impl StackspiritClient for SshStackspiritClient {
    async fn probe(&self) -> Result<StackspiritProbe, SpiritError> {
        let mut argv = self.base_argv();
        argv.push("--version".to_owned());
        let started = Instant::now();
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if output.status == 127 {
            return Err(SpiritError::new(
                SpiritErrorCode::StackspiritMissing,
                "stackspirit is not installed on the host",
            )
            .with_hint("Install StackSpirit on the host, then re-probe."));
        }
        let output = self.check_output(output)?;
        let version = crate::host::parse_version_line(&output.stdout_text()).ok_or_else(|| {
            SpiritError::new(
                SpiritErrorCode::StackspiritCommand,
                "stackspirit --version returned no version",
            )
        })?;
        Ok(StackspiritProbe {
            version,
            latency_ms,
            protocol_compatible: true,
        })
    }

    async fn fleet_status(&self) -> Result<FleetStatus, SpiritError> {
        self.read_fleet_status(READ_TIMEOUT).await
    }

    async fn fleet_status_initial(&self) -> Result<FleetStatus, SpiritError> {
        self.read_fleet_status(INITIAL_TIMEOUT).await
    }

    async fn capacity_report(&self) -> Result<CapacityReportDoc, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["capacity".to_owned(), "report".to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        let parsed = parse_capacity_report(&output.stdout)?;
        self.record_warnings(parsed.warnings);
        Ok(parsed.value)
    }

    async fn fleet_queue(&self) -> Result<Vec<FleetQueueRow>, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["fleet".to_owned(), "queue".to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        let parsed = parse_fleet_queue(&output.stdout)?;
        self.record_warnings(parsed.warnings);
        Ok(parsed.value)
    }

    async fn fleet_inbox(&self, all: bool) -> Result<Vec<InboxItem>, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["fleet".to_owned(), "inbox".to_owned()]);
        if all {
            argv.push("--all".to_owned());
        }
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        let parsed = parse_fleet_inbox(&output.stdout)?;
        self.record_warnings(parsed.warnings);
        Ok(parsed.value)
    }

    async fn job_action(
        &self,
        project: &str,
        job: &str,
        action: JobAction,
        reason: Option<&str>,
    ) -> Result<(), SpiritError> {
        ProjectName::parse(project)?;
        JobId::parse(job)?;
        let park_reason = if action == JobAction::Park {
            Some(validated_park_reason(reason)?)
        } else {
            None
        };
        let mut argv = self.base_argv();
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend(["job".to_owned(), action.as_str().to_owned(), job.to_owned()]);
        if let Some(reason) = park_reason {
            argv.extend(["--reason".to_owned(), reason.to_owned()]);
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        self.check_output(output)?;
        Ok(())
    }

    async fn set_job_executor(
        &self,
        project: &str,
        job: &str,
        executor: &str,
    ) -> Result<(), SpiritError> {
        ProjectName::parse(project)?;
        JobId::parse(job)?;
        let executor = validated_executor(executor)?;
        let mut argv = self.base_argv();
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend([
            "job".to_owned(),
            "set-executor".to_owned(),
            job.to_owned(),
            executor.to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        self.check_output(output)?;
        Ok(())
    }

    async fn brain_status(&self, scope: &str) -> Result<BrainStatusView, SpiritError> {
        let output = self.run_brain(scope, &["status"], READ_TIMEOUT).await?;
        parse_brain_status(&output.stdout)
    }

    async fn brain_snapshot(&self, scope: &str) -> Result<BrainSnapshotView, SpiritError> {
        let output = self.run_brain(scope, &["snapshot"], READ_TIMEOUT).await?;
        parse_brain_snapshot(&output.stdout)
    }

    async fn brain_recall(&self, scope: &str, query: &str) -> Result<BrainRecallView, SpiritError> {
        let query = validate_brain_query(query)?;
        // `--` keeps a query that starts with `-` from being read as a flag.
        let output = self
            .run_brain(scope, &["recall", "--", &query], READ_TIMEOUT)
            .await?;
        parse_brain_recall(&output.stdout)
    }

    async fn brain_graph(
        &self,
        scope: &str,
        query: Option<&str>,
    ) -> Result<BrainGraphView, SpiritError> {
        let output = match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(query) => {
                let query = validate_brain_query(query)?;
                self.run_brain(scope, &["graph", "--query", &query], READ_TIMEOUT)
                    .await?
            }
            None => self.run_brain(scope, &["graph"], READ_TIMEOUT).await?,
        };
        parse_brain_graph(&output.stdout)
    }

    async fn brain_reflect(&self, scope: &str) -> Result<BrainReflectView, SpiritError> {
        let output = self
            .run_brain(scope, &["reflect"], BRAIN_REFLECT_TIMEOUT)
            .await?;
        parse_brain_reflect(&output.stdout)
    }

    async fn brain_model(&self) -> Result<BrainModelView, SpiritError> {
        let output = self
            .run_brain(BRAIN_GLOBAL_SCOPE, &["model", "show"], READ_TIMEOUT)
            .await?;
        parse_brain_model(&output.stdout)
    }

    async fn brain_model_set(&self, model: &str) -> Result<BrainModelView, SpiritError> {
        let model = validate_brain_model(model)?;
        let args: Vec<&str> = if model == BRAIN_MODEL_LOCAL_ONLY {
            vec!["model", "local-only"]
        } else {
            // `--` keeps an id that starts with `-` from being read as a flag.
            vec!["model", "set", "--", &model]
        };
        let output = self
            .run_brain(BRAIN_GLOBAL_SCOPE, &args, BRAIN_REFLECT_TIMEOUT)
            .await?;
        parse_brain_model_set(&output.stdout)
    }

    async fn brain_install(&self, scope: &str) -> Result<BrainSidecarView, SpiritError> {
        let output = self
            .run_brain(scope, &["install"], BRAIN_INSTALL_TIMEOUT)
            .await?;
        parse_brain_install(&output.stdout)
    }

    async fn headroom_status(&self) -> Result<HeadroomStatusView, SpiritError> {
        let output = self.run_headroom("status", READ_TIMEOUT).await?;
        parse_headroom_status(&output.stdout)
    }

    async fn headroom_toggle(&self, enabled: bool) -> Result<HeadroomStatusView, SpiritError> {
        let action = if enabled { "enable" } else { "disable" };
        let output = self.run_headroom(action, BRAIN_REFLECT_TIMEOUT).await?;
        parse_headroom_status(&output.stdout)
    }

    async fn headroom_install(&self) -> Result<HeadroomStatusView, SpiritError> {
        let output = self.run_headroom("install", BRAIN_INSTALL_TIMEOUT).await?;
        parse_headroom_status(&output.stdout)
    }

    async fn project_history(&self, project: &str) -> Result<Vec<HistoryJobView>, SpiritError> {
        validate_history_project(project)?;
        let mut argv = self.base_argv();
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend(["job".to_owned(), "ls".to_owned(), "--all".to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        parse_history_jobs(project, &output.stdout)
    }

    async fn project_gc(&self, project: &str, apply: bool) -> Result<GcReportView, SpiritError> {
        validate_history_project(project)?;
        let mut argv = self.base_argv();
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend([
            "gc".to_owned(),
            "--older-than".to_owned(),
            HISTORY_GC_OLDER_THAN.to_owned(),
        ]);
        if apply {
            argv.push("--apply".to_owned());
        }
        let timeout = if apply { WRITE_TIMEOUT } else { READ_TIMEOUT };
        let output = self.run(&argv, timeout).await?;
        let output = self.check_output(output)?;
        parse_gc_report(&output.stdout)
    }

    async fn answer_inbox(
        &self,
        project: Option<&str>,
        id: &str,
        answer: &str,
    ) -> Result<InboxItem, SpiritError> {
        let trimmed = answer.trim();
        if trimmed.is_empty() || answer.len() > 10_000 || answer.contains('\u{0}') {
            return Err(SpiritError::invalid_input(
                "answer",
                "must be 1-10,000 bytes and contain no NUL",
            ));
        }
        InboxId::parse(id)?;
        let mut argv = self.base_argv();
        // Global inbox items have no project; SSH runs in the login home, so use
        // the reserved `_node` project like `session_takeover` does.
        let project = project.unwrap_or("_node");
        ProjectName::parse(project)?;
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend([
            "inbox".to_owned(),
            "answer".to_owned(),
            id.to_owned(),
            answer.to_owned(),
            "--by".to_owned(),
            "stackspirit".to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("inbox answer", err))
    }

    async fn dismiss_inbox(
        &self,
        project: Option<&str>,
        id: &str,
    ) -> Result<InboxItem, SpiritError> {
        InboxId::parse(id)?;
        let mut argv = self.base_argv();
        let project = project.unwrap_or("_node");
        ProjectName::parse(project)?;
        argv.extend(["--project".to_owned(), project.to_owned()]);
        push_json(&mut argv);
        argv.extend(["inbox".to_owned(), "dismiss".to_owned(), id.to_owned()]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("inbox dismiss", err))
    }

    async fn set_target(
        &self,
        target: u32,
        mode: TargetMode,
        override_: bool,
        reason: &str,
    ) -> Result<CapacityTarget, SpiritError> {
        let input = SetTargetInput {
            target,
            mode: mode.clone(),
            override_,
            reason: reason.trim().to_owned(),
        };
        input.validate()?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "capacity".to_owned(),
            "set".to_owned(),
            "--target".to_owned(),
            target.to_string(),
            "--mode".to_owned(),
            mode.as_str().to_owned(),
        ]);
        if override_ {
            argv.push("--override".to_owned());
        }
        argv.extend([
            "--reason".to_owned(),
            input.reason,
            "--by".to_owned(),
            "stackspirit".to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("capacity target", err))
    }

    async fn surface_pair(
        &self,
        request: SurfacePairRequest,
    ) -> Result<SurfacePairing, SpiritError> {
        request.validate()?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "surface".to_owned(),
            "pair".to_owned(),
            "--session".to_owned(),
            request.session,
            "--node".to_owned(),
            request.node,
            "--kind".to_owned(),
            request.kind.as_str().to_owned(),
        ]);
        if let Some(app) = request.app {
            argv.extend(["--app".to_owned(), app]);
        }
        if let Some(replace) = request.replace {
            argv.extend(["--replace".to_owned(), replace]);
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        let parsed: SurfacePairOutput = serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("surface pair", err))?;
        Ok(SurfacePairing::from_output(parsed))
    }

    async fn surface_list(&self, node: Option<&str>) -> Result<Vec<SurfaceEntry>, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["surface".to_owned(), "ls".to_owned()]);
        if let Some(node) = node {
            NodeName::parse(node)?;
            argv.extend(["--node".to_owned(), node.to_owned()]);
        }
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("surface list", err))
    }

    async fn surface_rotate(
        &self,
        request: SurfaceRotateRequest,
    ) -> Result<SurfaceRotateResult, SpiritError> {
        request.validate()?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["surface".to_owned(), "rotate".to_owned(), request.surface]);
        if let Some(node) = request.node {
            argv.extend(["--node".to_owned(), node]);
        }
        if let Some(wait) = request.wait {
            argv.extend(["--wait".to_owned(), wait]);
        }
        if let Some(grace) = request.grace {
            argv.extend(["--grace".to_owned(), grace]);
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("surface rotate", err))
    }

    async fn surface_revoke(&self, surface: &str) -> Result<SurfaceRevokeResult, SpiritError> {
        ensure_surface_id(surface)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "surface".to_owned(),
            "revoke".to_owned(),
            surface.to_owned(),
            "--yes".to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("surface revoke", err))
    }

    async fn session_takeover(
        &self,
        request: SessionTakeoverRequest,
    ) -> Result<SessionTakeoverResult, SpiritError> {
        request.validate()?;
        let mut argv = self.base_argv();
        argv.extend(["--project".to_owned(), request.project.clone()]);
        push_json(&mut argv);
        argv.extend([
            "session".to_owned(),
            "takeover".to_owned(),
            "--kind".to_owned(),
            "chat".to_owned(),
            "--holder".to_owned(),
            "stackspirit".to_owned(),
            "--node".to_owned(),
            request.node.clone(),
        ]);
        if let Some(label) = &request.label {
            argv.extend(["--label".to_owned(), label.clone()]);
        }
        argv.push(request.session.clone());
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        if !output.success() && takeover_unsupported(&output) {
            return Err(not_supported_takeover(
                "the installed StackSpirit does not provide `session takeover`",
            ));
        }
        let output = self.check_output(output)?;
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("session takeover", err))?;
        Ok(SessionTakeoverResult {
            session_id: request.session,
            previous: value
                .get("previous")
                .filter(|previous| !previous.is_null())
                .map(|previous| match previous.as_str() {
                    Some(text) => text.to_owned(),
                    None => previous.to_string(),
                }),
        })
    }

    async fn session_telemetry_set(
        &self,
        session_id: &str,
        telemetry: &SessionTelemetry,
    ) -> Result<(), SpiritError> {
        let rest = session_telemetry_set_args(session_id, telemetry)?;
        let mut argv = self.base_argv();
        argv.extend(rest);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        self.check_output(output)?;
        Ok(())
    }

    async fn session_telemetry_get(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionTelemetry>, SpiritError> {
        SessionId::parse(session_id)?;
        let mut argv = self.base_argv();
        argv.extend(
            ["--json", "session", "telemetry", session_id]
                .into_iter()
                .map(str::to_owned),
        );
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("session telemetry", err))?;
        let node = value.get("telemetry").unwrap_or(&value);
        if node.is_null() {
            return Ok(None);
        }
        Ok(serde_json::from_value(node.clone()).ok())
    }

    async fn session_tail(
        &self,
        project: &str,
        session_id: &str,
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> Result<crate::stackspirit::client::session_tail::SessionTailView, SpiritError> {
        let rest = crate::stackspirit::client::session_tail::session_tail_args(
            project, session_id, after_seq,
        )?;
        let mut argv = self.base_argv();
        argv.extend(rest);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        crate::stackspirit::client::session_tail::parse_session_tail(
            session_id,
            &output.stdout,
            after_seq,
            limit,
        )
    }

    async fn orchestrator_list(&self) -> Result<Vec<OrchestratorCard>, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["orchestrator".to_owned(), "ls".to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("orchestrator list", err))
    }

    async fn orchestrator_new(
        &self,
        request: OrchestratorNewRequest,
    ) -> Result<OrchestratorCard, SpiritError> {
        request.validate()?;
        let app = orchestrator_app_arg(&request.app)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "orchestrator".to_owned(),
            "new".to_owned(),
            "--node".to_owned(),
            request.node,
            "--app".to_owned(),
            app.to_owned(),
        ]);
        if let Some(project) = request.project {
            argv.extend(["--project".to_owned(), project]);
        }
        if let Some(name) = request.name {
            argv.extend(["--name".to_owned(), name]);
        }
        if request.force {
            argv.push("--force".to_owned());
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("orchestrator new", err))
    }

    async fn orchestrator_stop(&self, name: &str) -> Result<OrchestratorCard, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "orchestrator".to_owned(),
            "stop".to_owned(),
            name.to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("orchestrator stop", err))
    }

    async fn orchestrator_resume(&self, name: &str) -> Result<OrchestratorCard, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "orchestrator".to_owned(),
            "resume".to_owned(),
            name.to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("orchestrator resume", err))
    }

    async fn orchestrator_move(
        &self,
        name: &str,
        target: OrchestratorMoveTarget,
    ) -> Result<OrchestratorCard, SpiritError> {
        crate::service::validate_orchestrator_name(name)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "orchestrator".to_owned(),
            "move".to_owned(),
            name.to_owned(),
        ]);
        match target {
            OrchestratorMoveTarget::Home => argv.push("--home".to_owned()),
            OrchestratorMoveTarget::Node { node } => {
                let node = NodeName::parse(&node)?;
                argv.extend(["--node".to_owned(), node.as_str().to_owned()]);
            }
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        if !output.success() && takeover_unsupported(&output) {
            return Err(not_supported_move(
                "the installed StackSpirit does not provide `orchestrator move`",
            ));
        }
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout)
            .map_err(|err| SpiritError::parse("orchestrator move", err))
    }

    async fn project_add(
        &self,
        request: ProjectAddRequest,
    ) -> Result<ProjectAddOutcome, SpiritError> {
        request.validate()?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["project".to_owned(), "add".to_owned()]);
        match &request.source {
            ProjectSource::Folder { path } => argv.push(path.clone()),
            ProjectSource::Git { url } => argv.extend(["--git".to_owned(), url.clone()]),
        }
        argv.extend([
            "--name".to_owned(),
            request.name.clone(),
            "--init".to_owned(),
        ]);
        if request.orchestrator == Some(OrchestratorApp::Chat) {
            argv.extend([
                "--orchestrator".to_owned(),
                orchestrator_app_arg(&OrchestratorApp::Chat)?.to_owned(),
            ]);
        }
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        if !output.success() && takeover_unsupported(&output) {
            return Err(not_supported_project_add(
                "the installed StackSpirit does not provide `project add`",
            ));
        }
        let output = self.check_output(output).map_err(scrub_project_add_error)?;
        parse_project_bootstrap(&output.stdout)
    }

    async fn node_card(&self, project: Option<&str>, node: &str) -> Result<NodeCard, SpiritError> {
        NodeName::parse(node)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        if let Some(project) = project {
            ProjectName::parse(project)?;
            argv.extend(["--project".to_owned(), project.to_owned()]);
        }
        argv.extend(["node".to_owned(), "show".to_owned(), node.to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = self.check_output(output)?;
        serde_json::from_slice(&output.stdout).map_err(|err| SpiritError::parse("node show", err))
    }

    async fn secret_list(&self) -> Result<SecretListView, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend(["secret".to_owned(), "ls".to_owned()]);
        let output = self.run(&argv, READ_TIMEOUT).await?;
        let output = check_secret_output(output, None)?;
        parse_secret_list(&output.stdout)
    }

    async fn secret_set(&self, request: SecretSetRequest) -> Result<SecretSetOutcome, SpiritError> {
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "secret".to_owned(),
            "set".to_owned(),
            request.name().to_owned(),
        ]);
        let prompt = format!("value for {}: ", request.name());
        let mut input = Zeroizing::new(Vec::with_capacity(request.expose_value().len() + 1));
        input.extend_from_slice(request.expose_value().as_bytes());
        input.push(b'\n');
        let output = self
            .remote
            .run_with_prompt(&argv, &prompt, &input, WRITE_TIMEOUT)
            .await?;
        let output = check_secret_output(output, Some(request.name()))?;
        let outcome = parse_secret_set(&output.stdout)?;
        if outcome.name != request.name() {
            return Err(SpiritError::stackspirit_incompatible(
                "secret set",
                format!(
                    "StackSpirit stored {:?} instead of {:?}",
                    outcome.name,
                    request.name()
                ),
            ));
        }
        Ok(outcome)
    }

    async fn secret_remove(&self, name: &str) -> Result<SecretRemoveOutcome, SpiritError> {
        validate_secret_name(name)?;
        let mut argv = self.base_argv();
        push_json(&mut argv);
        argv.extend([
            "secret".to_owned(),
            "rm".to_owned(),
            name.to_owned(),
            "--yes".to_owned(),
        ]);
        let output = self.run(&argv, WRITE_TIMEOUT).await?;
        let output = check_secret_output(output, Some(name))?;
        parse_secret_remove(&output.stdout)
    }

    async fn asif_export(
        &self,
        project: &str,
        session: &str,
        options: AsifExportOptions,
    ) -> Result<AsifExport, SpiritError> {
        let (export, warnings) = crate::stackspirit::asif::export_asif(
            &self.remote,
            self.home.as_deref(),
            project,
            session,
            options,
        )
        .await?;
        self.record_warnings(warnings);
        Ok(export)
    }

    async fn asif_import(
        &self,
        project: &str,
        package: &[u8],
        options: AsifImportOptions,
    ) -> Result<AsifImportResponse, SpiritError> {
        let (response, warnings) = crate::stackspirit::asif::import_asif(
            &self.remote,
            self.home.as_deref(),
            project,
            package,
            options,
        )
        .await?;
        self.record_warnings(warnings);
        Ok(response)
    }

    fn take_warnings(&self) -> Vec<WireWarning> {
        let mut sink = self
            .warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *sink)
    }
}

#[derive(Debug)]
struct MockState {
    probe: StackspiritProbe,
    fleet_status: FleetStatus,
    capacity: CapacityReportDoc,
    queue: Vec<FleetQueueRow>,
    inbox: Vec<InboxItem>,
    fail_probe: Option<SpiritError>,
    fail_status: Option<SpiritError>,
    status_calls: u32,
    capacity_calls: u32,
    actions: Vec<(String, String, JobAction, Option<String>)>,
    targets: Vec<SetTargetInput>,
    executor_changes: Vec<(String, String, String)>,
    asif_export: Option<(AsifExportSummary, Vec<u8>)>,
    asif_import: Option<AsifImportResponse>,
    asif_exports: Vec<(String, String, AsifExportOptions)>,
    asif_imports: Vec<(String, usize, AsifImportOptions)>,
    warnings: Vec<WireWarning>,
    surfaces: Vec<SurfaceEntry>,
    surface_pairing: Option<SurfacePairOutput>,
    surface_rotation: Option<SurfaceRotateResult>,
    surface_revocation: Option<SurfaceRevokeResult>,
    surface_pair_calls: Vec<SurfacePairRequest>,
    surface_rotate_calls: Vec<SurfaceRotateRequest>,
    surface_revoke_calls: Vec<String>,
    orchestrators: Vec<OrchestratorCard>,
    orchestrator_new_result: Option<OrchestratorCard>,
    orchestrator_new_refusal: Option<SpiritError>,
    orchestrator_new_calls: Vec<OrchestratorNewRequest>,
    orchestrator_stop_calls: Vec<String>,
    orchestrator_resume_calls: Vec<String>,
    orchestrator_move_calls: Vec<(String, OrchestratorMoveTarget)>,
    project_add_calls: Vec<ProjectAddRequest>,
    history_jobs: Vec<HistoryJobView>,
    history_calls: Vec<String>,
    gc_preview: Option<GcReportView>,
    gc_applied: Option<GcReportView>,
    gc_calls: Vec<(String, bool)>,
    node_cards: Vec<NodeCard>,
    secrets: SecretListView,
}

/// A programmable in-memory client for tests and previews.
#[derive(Debug, Clone)]
pub struct MockStackspiritClient {
    state: Arc<Mutex<MockState>>,
}

impl MockStackspiritClient {
    /// Builds a mock from a fleet status and capacity report.
    #[must_use]
    pub fn new(fleet_status: FleetStatus, capacity: CapacityReportDoc) -> Self {
        Self {
            state: Arc::new(Mutex::new(MockState {
                probe: StackspiritProbe {
                    version: "0.4.0".to_owned(),
                    latency_ms: 42,
                    protocol_compatible: true,
                },
                fleet_status,
                capacity,
                queue: Vec::new(),
                inbox: Vec::new(),
                fail_probe: None,
                fail_status: None,
                status_calls: 0,
                capacity_calls: 0,
                actions: Vec::new(),
                targets: Vec::new(),
                executor_changes: Vec::new(),
                asif_export: None,
                asif_import: None,
                asif_exports: Vec::new(),
                asif_imports: Vec::new(),
                warnings: Vec::new(),
                surfaces: Vec::new(),
                surface_pairing: None,
                surface_rotation: None,
                surface_revocation: None,
                surface_pair_calls: Vec::new(),
                surface_rotate_calls: Vec::new(),
                surface_revoke_calls: Vec::new(),
                orchestrators: Vec::new(),
                orchestrator_new_result: None,
                orchestrator_new_refusal: None,
                orchestrator_new_calls: Vec::new(),
                orchestrator_stop_calls: Vec::new(),
                orchestrator_resume_calls: Vec::new(),
                orchestrator_move_calls: Vec::new(),
                project_add_calls: Vec::new(),
                history_jobs: Vec::new(),
                history_calls: Vec::new(),
                gc_preview: None,
                gc_applied: None,
                gc_calls: Vec::new(),
                node_cards: Vec::new(),
                secrets: SecretListView {
                    secrets: Vec::new(),
                    storage: None,
                },
            })),
        }
    }

    /// Sets the warnings the next `take_warnings` calls return.
    #[must_use]
    pub fn with_warnings(self, warnings: Vec<WireWarning>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .warnings = warnings;
        self
    }

    /// Replaces the probe result.
    #[must_use]
    pub fn with_probe(self, probe: StackspiritProbe) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .probe = probe;
        self
    }

    /// Replaces the queue rows.
    #[must_use]
    pub fn with_queue(self, queue: Vec<FleetQueueRow>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queue = queue;
        self
    }

    /// Replaces the inbox items.
    #[must_use]
    pub fn with_inbox(self, inbox: Vec<InboxItem>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .inbox = inbox;
        self
    }

    /// Configures the summary and package bytes returned by `asif_export`.
    #[must_use]
    pub fn with_asif_export(self, summary: AsifExportSummary, package: Vec<u8>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .asif_export = Some((summary, package));
        self
    }

    /// Configures the response returned by `asif_import`.
    #[must_use]
    pub fn with_asif_import(self, response: AsifImportResponse) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .asif_import = Some(response);
        self
    }

    /// Returns recorded ASIF export calls.
    #[must_use]
    pub fn asif_exports(&self) -> Vec<(String, String, AsifExportOptions)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .asif_exports
            .clone()
    }

    /// Returns recorded ASIF import calls.
    #[must_use]
    pub fn asif_imports(&self) -> Vec<(String, usize, AsifImportOptions)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .asif_imports
            .clone()
    }

    /// Replaces the `stackspirit surface ls` rows.
    #[must_use]
    pub fn with_surfaces(self, surfaces: Vec<SurfaceEntry>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surfaces = surfaces;
        self
    }

    /// Configures the `stackspirit surface pair` result.
    #[must_use]
    pub fn with_surface_pairing(self, pairing: SurfacePairOutput) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_pairing = Some(pairing);
        self
    }

    /// Configures the `stackspirit surface rotate` result.
    #[must_use]
    pub fn with_surface_rotation(self, rotation: SurfaceRotateResult) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_rotation = Some(rotation);
        self
    }

    /// Configures the `stackspirit surface revoke` result.
    #[must_use]
    pub fn with_surface_revocation(self, revocation: SurfaceRevokeResult) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_revocation = Some(revocation);
        self
    }

    /// Replaces the `stackspirit orchestrator ls` cards.
    #[must_use]
    pub fn with_orchestrators(self, orchestrators: Vec<OrchestratorCard>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrators = orchestrators;
        self
    }

    /// Configures the card returned by `stackspirit orchestrator new`.
    #[must_use]
    pub fn with_orchestrator_new_result(self, card: OrchestratorCard) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_new_result = Some(card);
        self
    }

    /// Makes `orchestrator new` behave like StackSpirit when `stackspirit-agent` refuses to start the app
    /// (`surface_missing` / `surface_ambiguous`): the home record is persisted first, then
    /// the call fails. The card from [`Self::with_orchestrator_new_result`] is the record.
    #[must_use]
    pub fn with_orchestrator_new_refusal(self, error: SpiritError) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_new_refusal = Some(error);
        self
    }

    /// Replaces the `stackspirit node show` cards.
    #[must_use]
    pub fn with_node_cards(self, cards: Vec<NodeCard>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .node_cards = cards;
        self
    }

    /// Replaces the `stackspirit secret ls` read model.
    #[must_use]
    pub fn with_secrets(self, secrets: SecretListView) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .secrets = secrets;
        self
    }

    /// Returns recorded surface-pair requests.
    #[must_use]
    pub fn surface_pair_calls(&self) -> Vec<SurfacePairRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_pair_calls
            .clone()
    }

    /// Returns recorded surface-rotate requests.
    #[must_use]
    pub fn surface_rotate_calls(&self) -> Vec<SurfaceRotateRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_rotate_calls
            .clone()
    }

    /// Returns recorded surface-revoke ids.
    #[must_use]
    pub fn surface_revoke_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surface_revoke_calls
            .clone()
    }

    /// Returns recorded orchestrator-new requests.
    #[must_use]
    pub fn orchestrator_new_calls(&self) -> Vec<OrchestratorNewRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_new_calls
            .clone()
    }

    /// Returns recorded orchestrator-stop names.
    #[must_use]
    pub fn orchestrator_stop_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_stop_calls
            .clone()
    }

    /// Returns recorded orchestrator-resume names.
    #[must_use]
    pub fn orchestrator_resume_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_resume_calls
            .clone()
    }

    /// Returns recorded orchestrator-move calls.
    #[must_use]
    pub fn orchestrator_move_calls(&self) -> Vec<(String, OrchestratorMoveTarget)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrator_move_calls
            .clone()
    }

    /// Returns recorded project-add requests.
    #[must_use]
    pub fn project_add_calls(&self) -> Vec<ProjectAddRequest> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .project_add_calls
            .clone()
    }

    /// Seeds the historic jobs `project_history` returns.
    #[must_use]
    pub fn with_history_jobs(self, jobs: Vec<HistoryJobView>) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .history_jobs = jobs;
        self
    }

    /// Seeds the GC preview and the report an apply returns.
    #[must_use]
    pub fn with_gc(self, preview: GcReportView, applied: GcReportView) -> Self {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.gc_preview = Some(preview);
            state.gc_applied = Some(applied);
        }
        self
    }

    /// Projects whose history was loaded.
    #[must_use]
    pub fn history_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .history_calls
            .clone()
    }

    /// Recorded `(project, apply)` GC calls.
    #[must_use]
    pub fn gc_calls(&self) -> Vec<(String, bool)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gc_calls
            .clone()
    }

    /// Makes `probe` fail.
    #[must_use]
    pub fn failing_probe(self, error: SpiritError) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_probe = Some(error);
        self
    }

    /// Makes `fleet_status` fail.
    #[must_use]
    pub fn failing_status(self, error: SpiritError) -> Self {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_status = Some(error);
        self
    }

    /// Restores a successful `fleet_status`.
    pub fn clear_status_failure(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fail_status = None;
    }

    /// Returns the number of `fleet_status` calls.
    #[must_use]
    pub fn status_calls(&self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status_calls
    }

    /// Returns the number of `capacity_report` calls.
    #[must_use]
    pub fn capacity_calls(&self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .capacity_calls
    }

    /// Returns recorded job actions.
    #[must_use]
    pub fn actions(&self) -> Vec<(String, String, JobAction, Option<String>)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .actions
            .clone()
    }

    /// Returns recorded `(project, job, executor)` changes.
    #[must_use]
    pub fn executor_changes(&self) -> Vec<(String, String, String)> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .executor_changes
            .clone()
    }

    /// Returns recorded target writes.
    #[must_use]
    pub fn targets(&self) -> Vec<SetTargetInput> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .targets
            .clone()
    }
}

#[async_trait]
impl StackspiritClient for MockStackspiritClient {
    async fn probe(&self) -> Result<StackspiritProbe, SpiritError> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(error) = &state.fail_probe {
            return Err(error.clone());
        }
        Ok(state.probe.clone())
    }

    async fn fleet_status(&self) -> Result<FleetStatus, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.status_calls = state.status_calls.saturating_add(1);
        if let Some(error) = &state.fail_status {
            return Err(error.clone());
        }
        Ok(state.fleet_status.clone())
    }

    async fn capacity_report(&self) -> Result<CapacityReportDoc, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.capacity_calls = state.capacity_calls.saturating_add(1);
        Ok(state.capacity.clone())
    }

    async fn fleet_queue(&self) -> Result<Vec<FleetQueueRow>, SpiritError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queue
            .clone())
    }

    async fn fleet_inbox(&self, _all: bool) -> Result<Vec<InboxItem>, SpiritError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .inbox
            .clone())
    }

    async fn job_action(
        &self,
        project: &str,
        job: &str,
        action: JobAction,
        reason: Option<&str>,
    ) -> Result<(), SpiritError> {
        let park_reason = if action == JobAction::Park {
            Some(validated_park_reason(reason)?.to_owned())
        } else {
            None
        };
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .actions
            .push((project.to_owned(), job.to_owned(), action, park_reason));
        Ok(())
    }

    async fn set_job_executor(
        &self,
        project: &str,
        job: &str,
        executor: &str,
    ) -> Result<(), SpiritError> {
        let executor = validated_executor(executor)?.to_owned();
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .executor_changes
            .push((project.to_owned(), job.to_owned(), executor));
        Ok(())
    }

    async fn brain_status(&self, scope: &str) -> Result<BrainStatusView, SpiritError> {
        validate_brain_scope(scope)?;
        Ok(BrainStatusView {
            scope: scope.to_owned(),
            mode: "fail_open_local".to_owned(),
            hindsight: BrainSidecarView {
                installed: false,
                version: None,
            },
            bank: format!("stackspirit-{scope}"),
            memory_bytes: 0,
            decisions_bytes: 0,
            retained_entries: 0,
            unsynced_entries: 0,
        })
    }

    async fn brain_snapshot(&self, scope: &str) -> Result<BrainSnapshotView, SpiritError> {
        validate_brain_scope(scope)?;
        Ok(BrainSnapshotView {
            scope: scope.to_owned(),
            mental_model_cached: false,
            mental_model: None,
            memory: String::new(),
            decisions: String::new(),
        })
    }

    async fn brain_recall(&self, scope: &str, query: &str) -> Result<BrainRecallView, SpiritError> {
        validate_brain_scope(scope)?;
        let query = validate_brain_query(query)?;
        Ok(BrainRecallView {
            scope: scope.to_owned(),
            query,
            hindsight: false,
            hits: Vec::new(),
            mental_model: None,
        })
    }

    async fn brain_graph(
        &self,
        scope: &str,
        query: Option<&str>,
    ) -> Result<BrainGraphView, SpiritError> {
        validate_brain_scope(scope)?;
        if let Some(query) = query.map(str::trim).filter(|q| !q.is_empty()) {
            validate_brain_query(query)?;
        }
        Ok(BrainGraphView {
            scope: scope.to_owned(),
            source: "local".to_owned(),
            nodes: Vec::new(),
            edges: Vec::new(),
        })
    }

    async fn brain_reflect(&self, scope: &str) -> Result<BrainReflectView, SpiritError> {
        validate_brain_scope(scope)?;
        Ok(BrainReflectView {
            scope: scope.to_owned(),
            via: "local".to_owned(),
            fallback_reason: None,
            mental_model_bytes: 0,
        })
    }

    async fn brain_model(&self) -> Result<BrainModelView, SpiritError> {
        Ok(BrainModelView {
            mode: "unset".to_owned(),
            model: None,
            layer: None,
        })
    }

    async fn brain_model_set(&self, model: &str) -> Result<BrainModelView, SpiritError> {
        let model = validate_brain_model(model)?;
        if model == BRAIN_MODEL_LOCAL_ONLY {
            return Ok(BrainModelView {
                mode: "local_only".to_owned(),
                model: None,
                layer: None,
            });
        }
        Ok(BrainModelView {
            mode: "hindsight".to_owned(),
            model: Some(model),
            layer: Some("direct".to_owned()),
        })
    }

    async fn brain_install(&self, scope: &str) -> Result<BrainSidecarView, SpiritError> {
        validate_brain_scope(scope)?;
        Ok(BrainSidecarView {
            installed: true,
            version: Some("mock".to_owned()),
        })
    }

    async fn headroom_status(&self) -> Result<HeadroomStatusView, SpiritError> {
        Ok(mock_headroom(false, false))
    }

    async fn headroom_toggle(&self, enabled: bool) -> Result<HeadroomStatusView, SpiritError> {
        Ok(mock_headroom(true, enabled))
    }

    async fn headroom_install(&self) -> Result<HeadroomStatusView, SpiritError> {
        Ok(mock_headroom(true, false))
    }

    async fn project_history(&self, project: &str) -> Result<Vec<HistoryJobView>, SpiritError> {
        validate_history_project(project)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.history_calls.push(project.to_owned());
        Ok(state.history_jobs.clone())
    }

    async fn project_gc(&self, project: &str, apply: bool) -> Result<GcReportView, SpiritError> {
        validate_history_project(project)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.gc_calls.push((project.to_owned(), apply));
        let report = if apply {
            state.gc_applied.clone()
        } else {
            state.gc_preview.clone()
        };
        report.ok_or_else(|| SpiritError::not_found("gc report"))
    }

    async fn answer_inbox(
        &self,
        _project: Option<&str>,
        id: &str,
        answer: &str,
    ) -> Result<InboxItem, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = state.inbox.iter().position(|item| item.id.as_str() == id) else {
            return Err(SpiritError::not_found(&format!("inbox item {id}")));
        };
        state.inbox[index].answer = Some(answer.to_owned());
        state.inbox[index].state = crate::wire::enums::InboxState::Answered;
        Ok(state.inbox[index].clone())
    }

    async fn dismiss_inbox(
        &self,
        _project: Option<&str>,
        id: &str,
    ) -> Result<InboxItem, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = state.inbox.iter().position(|item| item.id.as_str() == id) else {
            return Err(SpiritError::not_found(&format!("inbox item {id}")));
        };
        state.inbox[index].state = crate::wire::enums::InboxState::Dismissed;
        Ok(state.inbox[index].clone())
    }

    async fn set_target(
        &self,
        target: u32,
        mode: TargetMode,
        override_: bool,
        reason: &str,
    ) -> Result<CapacityTarget, SpiritError> {
        let input = SetTargetInput {
            target,
            mode: mode.clone(),
            override_,
            reason: reason.to_owned(),
        };
        input.validate()?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.targets.push(input);
        let mut updated = state.capacity.report.target.clone();
        updated.target_workers = target;
        updated.mode = mode;
        updated.is_override = override_;
        updated.set_by = "stackspirit".to_owned();
        updated.set_at = crate::time::Timestamp::now();
        updated.reason = reason.to_owned();
        Ok(updated)
    }

    async fn surface_pair(
        &self,
        request: SurfacePairRequest,
    ) -> Result<SurfacePairing, SpiritError> {
        request.validate()?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.surface_pair_calls.push(request);
        state
            .surface_pairing
            .clone()
            .map(SurfacePairing::from_output)
            .ok_or_else(|| {
                SpiritError::new(
                    SpiritErrorCode::Internal,
                    "the mock StackSpirit client has no configured surface pairing",
                )
            })
    }

    async fn surface_list(&self, _node: Option<&str>) -> Result<Vec<SurfaceEntry>, SpiritError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .surfaces
            .clone())
    }

    async fn surface_rotate(
        &self,
        request: SurfaceRotateRequest,
    ) -> Result<SurfaceRotateResult, SpiritError> {
        request.validate()?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.surface_rotate_calls.push(request);
        state.surface_rotation.clone().ok_or_else(|| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the mock StackSpirit client has no configured surface rotation",
            )
        })
    }

    async fn surface_revoke(&self, surface: &str) -> Result<SurfaceRevokeResult, SpiritError> {
        ensure_surface_id(surface)?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.surface_revoke_calls.push(surface.to_owned());
        state.surface_revocation.clone().ok_or_else(|| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the mock StackSpirit client has no configured surface revocation",
            )
        })
    }

    async fn orchestrator_list(&self) -> Result<Vec<OrchestratorCard>, SpiritError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .orchestrators
            .clone())
    }

    async fn orchestrator_new(
        &self,
        request: OrchestratorNewRequest,
    ) -> Result<OrchestratorCard, SpiritError> {
        request.validate()?;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.orchestrator_new_calls.push(request);
        if let Some(error) = state.orchestrator_new_refusal.clone() {
            if let Some(card) = state.orchestrator_new_result.clone() {
                if !state.orchestrators.iter().any(|c| c.name == card.name) {
                    state.orchestrators.push(card);
                }
            }
            return Err(error);
        }
        if let Some(card) = state.orchestrator_new_result.clone() {
            // Like StackSpirit, the created home record is listed afterwards.
            if !state.orchestrators.iter().any(|c| c.name == card.name) {
                state.orchestrators.push(card);
            }
        }
        state.orchestrator_new_result.clone().ok_or_else(|| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the mock StackSpirit client has no configured orchestrator",
            )
        })
    }

    async fn orchestrator_stop(&self, name: &str) -> Result<OrchestratorCard, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.orchestrator_stop_calls.push(name.to_owned());
        state
            .orchestrators
            .iter()
            .find(|card| card.name == name)
            .cloned()
            .ok_or_else(|| SpiritError::not_found(&format!("orchestrator {name}")))
    }

    async fn orchestrator_resume(&self, name: &str) -> Result<OrchestratorCard, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.orchestrator_resume_calls.push(name.to_owned());
        state
            .orchestrators
            .iter()
            .find(|card| card.name == name)
            .cloned()
            .ok_or_else(|| SpiritError::not_found(&format!("orchestrator {name}")))
    }

    async fn orchestrator_move(
        &self,
        name: &str,
        target: OrchestratorMoveTarget,
    ) -> Result<OrchestratorCard, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .orchestrator_move_calls
            .push((name.to_owned(), target.clone()));
        let new_node = match target {
            OrchestratorMoveTarget::Home => None,
            OrchestratorMoveTarget::Node { node } => Some(NodeName::parse(&node)?),
        };
        let card = state
            .orchestrators
            .iter_mut()
            .find(|card| card.name == name)
            .ok_or_else(|| SpiritError::not_found(&format!("orchestrator {name}")))?;
        card.node = new_node;
        Ok(card.clone())
    }

    async fn project_add(
        &self,
        request: ProjectAddRequest,
    ) -> Result<ProjectAddOutcome, SpiritError> {
        request.validate()?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .project_add_calls
            .push(request.clone());
        Ok(ProjectAddOutcome {
            project: request.name,
            initialized: true,
            orchestrator: None,
        })
    }

    async fn node_card(&self, _project: Option<&str>, node: &str) -> Result<NodeCard, SpiritError> {
        NodeName::parse(node)?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .node_cards
            .iter()
            .find(|card| card.name.as_str() == node)
            .cloned()
            .ok_or_else(|| SpiritError::not_found(&format!("node {node}")))
    }

    async fn secret_list(&self) -> Result<SecretListView, SpiritError> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .secrets
            .clone())
    }

    async fn secret_set(
        &self,
        _request: SecretSetRequest,
    ) -> Result<SecretSetOutcome, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the mock StackSpirit client has no server secret store",
        )
        .with_hint("Connect to a host to store secrets with `stackspirit secret set`."))
    }

    async fn secret_remove(&self, _name: &str) -> Result<SecretRemoveOutcome, SpiritError> {
        Err(SpiritError::new(
            SpiritErrorCode::Gate,
            "the mock StackSpirit client has no server secret store",
        )
        .with_hint("Connect to a host to remove secrets with `stackspirit secret rm`."))
    }

    async fn asif_export(
        &self,
        project: &str,
        session: &str,
        options: AsifExportOptions,
    ) -> Result<AsifExport, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .asif_exports
            .push((project.to_owned(), session.to_owned(), options));
        let Some((summary, package)) = state.asif_export.clone() else {
            return Err(SpiritError::new(
                SpiritErrorCode::Internal,
                "the mock ASIF export has no configured package",
            ));
        };
        let requested = SessionId::parse(session)?;
        if !summary.is_for_session(&requested) {
            return Err(SpiritError::not_found(&format!("session {session}")));
        }
        Ok(AsifExport {
            summary,
            package: AsifPackage::new(package),
        })
    }

    async fn asif_import(
        &self,
        project: &str,
        package: &[u8],
        options: AsifImportOptions,
    ) -> Result<AsifImportResponse, SpiritError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .asif_imports
            .push((project.to_owned(), package.len(), options));
        state.asif_import.clone().ok_or_else(|| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the mock ASIF import has no configured response",
            )
        })
    }

    fn take_warnings(&self) -> Vec<WireWarning> {
        std::mem::take(
            &mut self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .warnings,
        )
    }
}

/// Read-only live view of one universal session's event log (`stackspirit session tail`).
pub mod session_tail {
    use crate::error::{SpiritError, SpiritErrorCode, redact};
    use crate::wire::ids::{ProjectName, SessionId};

    /// Largest page of events a caller may request.
    pub const SESSION_TAIL_MAX_LIMIT: u32 = 500;
    /// Default page size.
    pub const SESSION_TAIL_DEFAULT_LIMIT: u32 = 200;
    const SUMMARY_CHARS: usize = 200;
    const DETAIL_CHARS: usize = 1200;

    /// One session event, reduced to what the Meadow timeline shows.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct SessionEventView {
        /// Sequence number within the session.
        pub seq: u64,
        /// Event timestamp as StackSpirit wrote it.
        pub at: String,
        /// Event type such as `assistant.message` or `tool.call`.
        pub kind: String,
        /// `user`, `assistant`, `system`, `tool` or the raw value.
        pub actor: String,
        /// One redacted line.
        pub summary: String,
        /// Longer redacted text, when the event has any.
        pub detail: Option<String>,
    }

    /// A page of the session's event log.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    pub struct SessionTailView {
        /// The session that was read.
        pub session_id: String,
        /// Events oldest first.
        pub events: Vec<SessionEventView>,
        /// Pass this as `after_seq` on the next poll.
        pub next_seq: u64,
    }

    /// Validates the inputs and builds the argv after the common `stackspirit [--home H]` prefix.
    ///
    /// StackSpirit's `session tail` has `--from <N>` (start after this sequence number) and no
    /// `--limit`; the limit is applied client-side by [`parse_session_tail`].
    pub fn session_tail_args(
        project: &str,
        session_id: &str,
        after_seq: Option<u64>,
    ) -> Result<Vec<String>, SpiritError> {
        ProjectName::parse(project)?;
        SessionId::parse(session_id)?;
        let mut argv = vec![
            "--project".to_owned(),
            project.to_owned(),
            "--json".to_owned(),
            "session".to_owned(),
            "tail".to_owned(),
        ];
        if let Some(seq) = after_seq {
            argv.extend(["--from".to_owned(), seq.to_string()]);
        }
        argv.push(session_id.to_owned());
        Ok(argv)
    }

    /// Parses `stackspirit --json session tail` output into a redacted view.
    pub fn parse_session_tail(
        session_id: &str,
        stdout: &[u8],
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> Result<SessionTailView, SpiritError> {
        let text = String::from_utf8_lossy(stdout);
        let rows = collect_rows(&text)?;
        let floor = after_seq.unwrap_or(0);
        let mut events: Vec<SessionEventView> = rows
            .iter()
            .filter_map(event_view)
            .filter(|event| after_seq.is_none() || event.seq > floor)
            .collect();
        events.sort_by_key(|event| event.seq);
        let limit = limit
            .unwrap_or(SESSION_TAIL_DEFAULT_LIMIT)
            .clamp(1, SESSION_TAIL_MAX_LIMIT) as usize;
        if events.len() > limit {
            // Keep the newest page when polling from scratch, the oldest when resuming.
            if after_seq.is_some() {
                events.truncate(limit);
            } else {
                events.drain(..events.len() - limit);
            }
        }
        let next_seq = events.last().map_or(floor, |event| event.seq.max(floor));
        Ok(SessionTailView {
            session_id: session_id.to_owned(),
            events,
            next_seq,
        })
    }

    fn collect_rows(text: &str) -> Result<Vec<serde_json::Value>, SpiritError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            return match value {
                serde_json::Value::Array(rows) => Ok(rows),
                serde_json::Value::Object(map) => match map.get("events") {
                    Some(serde_json::Value::Array(rows)) => Ok(rows.clone()),
                    _ if map.contains_key("seq") => Ok(vec![serde_json::Value::Object(map)]),
                    _ => Ok(Vec::new()),
                },
                _ => Err(SpiritError::new(
                    SpiritErrorCode::Parse,
                    "session tail: unexpected JSON shape",
                )),
            };
        }
        let mut rows = Vec::new();
        for line in trimmed.lines().filter(|line| !line.trim().is_empty()) {
            let value = serde_json::from_str(line)
                .map_err(|err| SpiritError::parse("session tail", err))?;
            rows.push(value);
        }
        Ok(rows)
    }

    fn event_view(row: &serde_json::Value) -> Option<SessionEventView> {
        let seq = row.get("seq")?.as_u64()?;
        let kind = row
            .get("type")
            .or_else(|| row.get("kind"))
            .and_then(|value| value.as_str())
            .unwrap_or("unknown")
            .to_owned();
        let at = row
            .get("ts")
            .or_else(|| row.get("at"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned();
        let actor = row
            .get("actor")
            .and_then(|value| value.as_str())
            .unwrap_or("system")
            .to_owned();
        let payload = row.get("payload").unwrap_or(&serde_json::Value::Null);
        let (summary, detail) = describe(&kind, payload);
        Some(SessionEventView {
            seq,
            at,
            kind,
            actor,
            summary: clip(&redact(&summary), SUMMARY_CHARS),
            detail: detail
                .filter(|text| !text.trim().is_empty())
                .map(|text| clip(&redact(&text), DETAIL_CHARS)),
        })
    }

    fn text_of(payload: &serde_json::Value, key: &str) -> String {
        payload
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn first_line(text: &str) -> String {
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_owned()
    }

    fn describe(kind: &str, payload: &serde_json::Value) -> (String, Option<String>) {
        match kind {
            "assistant.message" | "user.message" | "assistant.reasoning" | "note" => {
                let text = text_of(payload, "text");
                let label = match kind {
                    "user.message" => "You",
                    "assistant.reasoning" => "Thinking",
                    "note" => "Note",
                    _ => "Assistant",
                };
                let line = first_line(&text);
                (
                    if line.is_empty() {
                        label.to_owned()
                    } else {
                        format!("{label}: {line}")
                    },
                    Some(text),
                )
            }
            "tool.call" => {
                let name = text_of(payload, "name");
                let input = payload.get("input").cloned().unwrap_or_default();
                let command = input
                    .get("command")
                    .or_else(|| input.get("cmd"))
                    .or_else(|| input.get("file_path"))
                    .or_else(|| input.get("path"))
                    .and_then(|value| value.as_str())
                    .map(first_line);
                let summary = match command {
                    Some(command) if !command.is_empty() => format!("{name}: {command}"),
                    _ => format!("Tool call: {name}"),
                };
                (summary, Some(input.to_string()))
            }
            "tool.result" => {
                let ok = payload
                    .get("ok")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(true);
                let exit = payload
                    .get("exit_code")
                    .and_then(|value| value.as_i64())
                    .map(|code| format!(" (exit {code})"))
                    .unwrap_or_default();
                let output = text_of(payload, "output");
                (
                    format!(
                        "{}{exit}",
                        if ok {
                            "Tool result: ok"
                        } else {
                            "Tool result: failed"
                        }
                    ),
                    Some(output),
                )
            }
            "turn.started" => (
                format!(
                    "Turn {} started",
                    payload.get("turn").and_then(|v| v.as_u64()).unwrap_or(0)
                ),
                None,
            ),
            "turn.ended" => (
                format!(
                    "Turn {} ended ({})",
                    payload.get("turn").and_then(|v| v.as_u64()).unwrap_or(0),
                    text_of(payload, "stop_reason")
                ),
                None,
            ),
            "file.change" => (
                format!(
                    "File {}: {}",
                    text_of(payload, "op"),
                    text_of(payload, "path")
                ),
                None,
            ),
            "error" => {
                let message = text_of(payload, "message");
                (format!("Error: {}", first_line(&message)), Some(message))
            }
            other => {
                let message = payload
                    .get("summary")
                    .or_else(|| payload.get("message"))
                    .and_then(|value| value.as_str())
                    .map(str::to_owned)
                    .unwrap_or_default();
                if message.is_empty() {
                    (other.to_owned(), None)
                } else {
                    (format!("{other}: {}", first_line(&message)), Some(message))
                }
            }
        }
    }

    fn clip(text: &str, max: usize) -> String {
        if text.chars().count() <= max {
            return text.to_owned();
        }
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[async_trait]
impl crate::engine::chat::local::SessionTelemetrySink for SshStackspiritClient {
    async fn push(&self, session_id: &str, telemetry: &SessionTelemetry) {
        let _ = self.session_telemetry_set(session_id, telemetry).await;
    }

    async fn read(&self, session_id: &str) -> Option<SessionTelemetry> {
        self.session_telemetry_get(session_id).await.ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::FakeCommandRunner;

    const ITEM_ID: &str = "01JCF5WQ8ZK3M2V7N4P6R8T0AD";
    const ITEM_JSON: &str = r#"{"id":"01JCF5WQ8ZK3M2V7N4P6R8T0AD","project":null,"job_id":null,"kind":"question","title":"Capacity: 1 workers","body":"b","options":["keep","apply"],"state":"answered","answer":"keep","answered_by":"stackspirit","created_at":"2026-11-14T10:00:00.000Z","answered_at":"2026-11-14T10:01:00.000Z"}"#;

    fn client(home: Option<&str>) -> (Arc<FakeCommandRunner>, SshStackspiritClient) {
        let fake = Arc::new(FakeCommandRunner::new(vec![CommandOutput::ok(ITEM_JSON)]));
        let target = SshTarget::new("owner", "192.0.2.10", 2222).unwrap();
        let client = SshStackspiritClient::new(
            fake.clone(),
            target,
            SshOptions::new("/tmp/opencode/known_hosts"),
            home.map(str::to_owned),
        );
        (fake, client)
    }

    #[tokio::test]
    async fn answer_inbox_without_project_passes_the_node_project() {
        let (fake, client) = client(Some("/home/user"));
        client.answer_inbox(None, ITEM_ID, "keep").await.unwrap();
        let calls = fake.calls();
        let command = calls[0].args.last().cloned().unwrap();
        assert!(
            command.contains("'--project' '_node' '--json' 'inbox' 'answer'"),
            "{command}"
        );
        assert!(command.contains("'--by' 'stackspirit'"));
    }

    #[tokio::test]
    async fn answer_inbox_with_project_keeps_that_project() {
        let (fake, client) = client(None);
        client
            .answer_inbox(Some("stackspirit"), ITEM_ID, "keep")
            .await
            .unwrap();
        let command = fake.calls()[0].args.last().cloned().unwrap();
        assert!(
            command.contains("'--project' 'stackspirit' '--json'"),
            "{command}"
        );
    }

    #[tokio::test]
    async fn dismiss_inbox_without_project_passes_the_node_project() {
        let (fake, client) = client(Some("/home/user"));
        client.dismiss_inbox(None, ITEM_ID).await.unwrap();
        let command = fake.calls()[0].args.last().cloned().unwrap();
        assert!(
            command.contains("'--project' '_node' '--json' 'inbox' 'dismiss'"),
            "{command}"
        );
        assert!(command.contains(ITEM_ID));
        assert!(!command.contains("'answer'"));
    }

    #[tokio::test]
    async fn dismiss_inbox_with_project_keeps_that_project() {
        let (fake, client) = client(None);
        client
            .dismiss_inbox(Some("stackspirit"), ITEM_ID)
            .await
            .unwrap();
        let command = fake.calls()[0].args.last().cloned().unwrap();
        assert!(
            command.contains("'--project' 'stackspirit' '--json'"),
            "{command}"
        );
    }

    #[tokio::test]
    async fn dismiss_inbox_rejects_a_malformed_id() {
        let (fake, client) = client(None);
        assert!(client.dismiss_inbox(None, "nope").await.is_err());
        assert!(fake.calls().is_empty());
    }
}
