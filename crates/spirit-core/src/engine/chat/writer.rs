//! The core writer/lease manager for `docs/SESSION-TAKEOVER.md` Phase 1.
//!
//! [`ChatWriter`] owns at most one `stackspirit orchestrator attach` child for one chat
//! session. It probes whether a takeover is honest, spawns the child with argv only,
//! reads its one-time grant, validates it and drops the token, watches the
//! authoritative endpoint for a replaced lease, and releases the child on demand or on
//! drop. Setup and engine-backed chats never use this manager.
//!
//! The lease token is parsed into a [`Zeroizing`] value, validated and dropped before
//! the grant is returned. It is never stored, logged, serialized or put in an error.
//! Surface ids, endpoint URLs, ports and native session ids stay core-only too.

use std::fmt;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use zeroize::Zeroizing;

use crate::engine::chat::diag;
use crate::engine::chat::endpoint::{
    AuthDocument, ConnectedAgentCell, ConnectedAgentNode, EndpointAccessWire, NodeLocality,
    ResolvedEndpoint, SessionOwnerWire, StackspiritEndpointResolver, StackspiritEnv,
    classify_node_locality, parse_loopback_url, valid_orchestrator_name, valid_surface_id,
};
use crate::engine::chat::model::{
    ChatActivity, ChatOwnershipView, ChatSessionId, ChatWriterReason, ChatWriterState,
    ChatWriterView,
};
use crate::engine::chat::surface::SurfaceIdentity;
use crate::error::{SpiritError, SpiritErrorCode};

/// The bounded capability-probe budget from `docs/SESSION-TAKEOVER.md` §2.4.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// The hard attach budget; a stalled handshake is reaped and reported as a timeout.
pub const ATTACH_TIMEOUT: Duration = Duration::from_secs(15);
/// The graceful release budget for a held child.
pub const RELEASE_TIMEOUT: Duration = Duration::from_secs(3);
/// The release budget for a child still waiting on its grant.
pub const ATTACH_DRAIN_TIMEOUT: Duration = Duration::from_secs(6);
/// The watch interval while the writer is held.
pub const WATCH_INTERVAL: Duration = Duration::from_secs(15);
/// One transient watch failure is retried after this delay.
pub const WATCH_RETRY_DELAY: Duration = Duration::from_secs(2);
/// The largest accepted attach grant document.
const MAX_GRANT_DOCUMENT: usize = 64 * 1024;
/// The longest accepted lease token.
const MAX_TOKEN_CHARS: usize = 512;
/// The most stderr kept for diagnostics. It is core-only and never rendered.
const MAX_STDERR_CHARS: usize = 1_000;
/// The most stderr lines kept for diagnostics.
const MAX_STDERR_LINES: usize = 200;
/// Extra wait after a forced kill.
const FORCE_WAIT: Duration = Duration::from_secs(1);
/// How often a drop reaper checks whether the child exited.
const REAP_SLICE: Duration = Duration::from_millis(100);

/// One chat session the writer manager may attach.
///
/// The orchestrator name and shell session key are safe metadata. The StackSpirit home session
/// id and native OpenCode session id stay core-only and never become a view or error.
#[derive(Clone)]
pub struct WriterTarget {
    orchestrator: String,
    session: ChatSessionId,
    expected_session_id: String,
    native_session_id: String,
    node: Option<String>,
}

impl WriterTarget {
    /// Builds a target from core-only identity values.
    #[must_use]
    pub fn new(
        orchestrator: impl Into<String>,
        session: ChatSessionId,
        expected_session_id: impl Into<String>,
        native_session_id: impl Into<String>,
    ) -> Self {
        Self {
            orchestrator: orchestrator.into(),
            session,
            expected_session_id: expected_session_id.into(),
            native_session_id: native_session_id.into(),
            node: None,
        }
    }

    /// Adds the safe node name used to build the default surface label.
    #[must_use]
    pub fn with_node(mut self, node: Option<String>) -> Self {
        self.node = node;
        self
    }

    /// True when two targets describe the same StackSpirit session and native log.
    fn matches(&self, other: &Self) -> bool {
        self.orchestrator == other.orchestrator
            && self.session == other.session
            && self.expected_session_id == other.expected_session_id
            && self.native_session_id == other.native_session_id
    }
}

impl fmt::Debug for WriterTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterTarget")
            .field("orchestrator", &self.orchestrator)
            .field("session", &self.session)
            .field("expected_session_id", &"[redacted]")
            .field("native_session_id", &"[redacted]")
            .field("node", &self.node)
            .finish()
    }
}

/// Configuration for one [`ChatWriter`] and its attach child.
///
/// Production uses [`Self::new`]. Integration tests override the child environment and
/// the timeouts so they never touch a real StackSpirit home, keychain, network or engine.
#[derive(Clone)]
pub struct ChatWriterConfig {
    child_environment: StackspiritEnv,
    holder: String,
    label: Option<String>,
    probe_timeout: Duration,
    attach_timeout: Duration,
    release_timeout: Duration,
    attach_drain_timeout: Duration,
    watch_interval: Duration,
    watch_retry_delay: Duration,
    connected_agent: ConnectedAgentCell,
    surface: SurfaceIdentity,
}

impl fmt::Debug for ChatWriterConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatWriterConfig")
            .field("holder", &self.holder)
            .field("label", &self.label)
            .field("probe_timeout", &self.probe_timeout)
            .field("attach_timeout", &self.attach_timeout)
            .field("release_timeout", &self.release_timeout)
            .field("attach_drain_timeout", &self.attach_drain_timeout)
            .field("watch_interval", &self.watch_interval)
            .field("watch_retry_delay", &self.watch_retry_delay)
            .finish_non_exhaustive()
    }
}

impl Default for ChatWriterConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatWriterConfig {
    /// Builds the production configuration: holder `stackspirit`, inherited child environment
    /// and the bounded §2.4 timeouts.
    #[must_use]
    pub fn new() -> Self {
        Self {
            child_environment: StackspiritEnv::from_process(),
            holder: "stackspirit".to_owned(),
            label: None,
            probe_timeout: PROBE_TIMEOUT,
            attach_timeout: ATTACH_TIMEOUT,
            release_timeout: RELEASE_TIMEOUT,
            attach_drain_timeout: ATTACH_DRAIN_TIMEOUT,
            watch_interval: WATCH_INTERVAL,
            watch_retry_delay: WATCH_RETRY_DELAY,
            connected_agent: ConnectedAgentCell::default(),
            surface: SurfaceIdentity::default(),
        }
    }

    /// Overrides where the stable surface id is persisted (`surface.json`, mode 0600).
    #[must_use]
    pub fn with_surface_dir(mut self, dir: &std::path::Path) -> Self {
        self.surface = SurfaceIdentity::in_dir(dir);
        self
    }

    /// The app install's stable surface identity.
    #[must_use]
    pub fn surface(&self) -> &SurfaceIdentity {
        &self.surface
    }

    /// Names the agent node this app is connected to. A node-hosted orchestrator on exactly
    /// that node, on this machine, is co-located and can be taken over through
    /// `agent orchestrator attach`; any other node stays `node_hosted`.
    #[must_use]
    pub fn with_connected_agent(mut self, connected: Option<ConnectedAgentNode>) -> Self {
        self.connected_agent = ConnectedAgentCell::new(connected);
        self
    }

    /// Shares a live connected-agent slot. Writers built from this config, including ones
    /// already running, see later updates (connect, reconnect, disconnect).
    #[must_use]
    pub fn with_connected_agent_cell(mut self, cell: ConnectedAgentCell) -> Self {
        self.connected_agent = cell;
        self
    }

    /// Overrides the child `PATH`. Only tests call this.
    #[must_use]
    pub fn with_path_env(mut self, path: impl Into<std::ffi::OsString>) -> Self {
        self.child_environment = self.child_environment.with_path(path);
        self
    }

    /// Overrides the child `STACKSPIRIT_AGENT_HOME`. Only tests call this.
    #[must_use]
    pub fn with_agent_home(mut self, path: impl Into<std::ffi::OsString>) -> Self {
        self.child_environment = self.child_environment.with_agent_home(path);
        self
    }

    /// Overrides the child home (`STACKSPIRIT_HOME`/`STACKSPIRIT_HOME`). Only tests call this.
    #[must_use]
    pub fn with_home_env(mut self, path: impl Into<std::ffi::OsString>) -> Self {
        self.child_environment = self.child_environment.with_home(path);
        self
    }

    /// Overrides the fixed holder name. Production keeps `stackspirit`.
    #[must_use]
    pub fn with_holder(mut self, holder: impl Into<String>) -> Self {
        self.holder = holder.into();
        self
    }

    /// Sets the optional friendly surface label built by core.
    #[must_use]
    pub fn with_label(mut self, label: Option<String>) -> Self {
        self.label = label;
        self
    }

    /// Overrides the capability-probe budget.
    #[must_use]
    pub fn with_probe_timeout(mut self, timeout: Duration) -> Self {
        self.probe_timeout = timeout;
        self
    }

    /// Overrides the attach budget.
    #[must_use]
    pub fn with_attach_timeout(mut self, timeout: Duration) -> Self {
        self.attach_timeout = timeout;
        self
    }

    /// Overrides the graceful release budget.
    #[must_use]
    pub fn with_release_timeout(mut self, timeout: Duration) -> Self {
        self.release_timeout = timeout;
        self
    }

    /// Overrides the release budget for a child still waiting on its grant.
    #[must_use]
    pub fn with_attach_drain_timeout(mut self, timeout: Duration) -> Self {
        self.attach_drain_timeout = timeout;
        self
    }

    /// Overrides the held-lease watch interval.
    #[must_use]
    pub fn with_watch_interval(mut self, interval: Duration) -> Self {
        self.watch_interval = interval;
        self
    }

    /// Overrides the one-transient-failure watch retry delay.
    #[must_use]
    pub fn with_watch_retry_delay(mut self, delay: Duration) -> Self {
        self.watch_retry_delay = delay;
        self
    }
}

/// A typed writer/takeover failure.
///
/// Variants carry no raw StackSpirit text, path, URL, port, surface id or token. They map to
/// the stable `chat_takeover_*`, `chat_writer_lost`, `chat_read_only` and
/// `harness_not_wired` prefixes from `docs/SESSION-TAKEOVER.md` §2.8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatWriterError {
    /// The chat is app-owned (setup or engine-backed) and has no StackSpirit writer harness.
    HarnessNotWired,
    /// This provider does not install the writer manager.
    WriterNotConfigured,
    /// StackSpirit reports a node-hosted orchestrator.
    NodeHosted,
    /// There is no co-located StackSpirit home endpoint for this orchestrator.
    NotHome,
    /// The orchestrator has no live loopback endpoint.
    OrchestratorStopped,
    /// The installed StackSpirit has no `orchestrator attach` command.
    StackspiritTooOld,
    /// A live owner appeared before the attach and `--takeover` was not confirmed.
    AttachConflict,
    /// StackSpirit refused the attach (for example a node-only or stopped record).
    AttachRefused,
    /// The attach child did not answer within the attach budget.
    AttachTimeout,
    /// The attach child failed or returned an unusable document.
    AttachFailed,
    /// The grant failed validation before any write.
    GrantRejected,
    /// The grant named another StackSpirit session or native OpenCode session.
    SessionMismatch,
    /// The lease was replaced, disappeared or could not be verified.
    LeaseLost,
    /// A send was attempted without this app holding the writer lease.
    ReadOnly,
    /// The attach child printed a grant but the home still reports another owner.
    TakeoverUnpublished,
}

impl ChatWriterError {
    /// The safe view reason for this failure, when one exists.
    #[must_use]
    pub fn reason(self) -> Option<ChatWriterReason> {
        match self {
            Self::NodeHosted => Some(ChatWriterReason::NodeHosted),
            Self::NotHome => Some(ChatWriterReason::NotHome),
            Self::OrchestratorStopped => Some(ChatWriterReason::OrchestratorStopped),
            Self::StackspiritTooOld => Some(ChatWriterReason::StackspiritTooOld),
            Self::AttachRefused => Some(ChatWriterReason::AttachRefused),
            Self::AttachTimeout | Self::AttachFailed => Some(ChatWriterReason::AttachFailed),
            Self::SessionMismatch => Some(ChatWriterReason::SessionMismatch),
            Self::LeaseLost => Some(ChatWriterReason::LeaseLost),
            Self::HarnessNotWired
            | Self::WriterNotConfigured
            | Self::AttachConflict
            | Self::GrantRejected
            | Self::TakeoverUnpublished
            | Self::ReadOnly => None,
        }
    }

    /// Maps the failure to the existing safe error card.
    #[must_use]
    pub fn spirit(self) -> SpiritError {
        let (code, message, hint) = match self {
            Self::HarnessNotWired => (
                SpiritErrorCode::Gate,
                "harness_not_wired: this chat is app-owned and has no StackSpirit writer harness",
                Some("Use the bundled chat for setup and engine-backed projects."),
            ),
            Self::WriterNotConfigured => (
                SpiritErrorCode::Gate,
                "chat_takeover_unavailable: the chat writer is not enabled in this build",
                None,
            ),
            Self::NodeHosted => (
                SpiritErrorCode::Gate,
                "chat_takeover_unavailable: StackSpirit reports a node-hosted orchestrator; only a home-hosted orchestrator can be attached",
                Some(
                    "Wait for StackSpirit node-side attach or run the app on the StackSpirit home.",
                ),
            ),
            Self::NotHome => (
                SpiritErrorCode::Gate,
                "chat_takeover_unavailable: no co-located StackSpirit home endpoint was found for this orchestrator",
                Some(
                    "Run StackSpirit on the StackSpirit home; remote attach is not part of this design.",
                ),
            ),
            Self::OrchestratorStopped => (
                SpiritErrorCode::Gate,
                "chat_takeover_unavailable: the orchestrator has no live loopback endpoint",
                Some("Resume the orchestrator in StackSpirit, then try again."),
            ),
            Self::StackspiritTooOld => (
                SpiritErrorCode::Gate,
                "chat_takeover_unsupported: the installed StackSpirit has no `orchestrator attach` command",
                Some("Upgrade StackSpirit to 0.5.1 or newer."),
            ),
            Self::AttachConflict => (
                SpiritErrorCode::Conflict,
                "chat_takeover_conflict: another surface started writing before the attach",
                Some("Confirm a takeover, then try again."),
            ),
            Self::AttachRefused => (
                SpiritErrorCode::Gate,
                "chat_takeover_unavailable: StackSpirit refused the attach",
                None,
            ),
            Self::AttachTimeout => (
                SpiritErrorCode::Gate,
                "chat_takeover_failed: the takeover did not answer within 15 seconds",
                Some(
                    "Nothing changed. Try Take over again; a lease StackSpirit recorded clears within 60 seconds.",
                ),
            ),
            Self::AttachFailed | Self::GrantRejected => (
                SpiritErrorCode::Gate,
                "chat_takeover_failed: the attach child failed or returned an unusable grant",
                Some("Retry once; if it keeps failing, update StackSpirit."),
            ),
            Self::TakeoverUnpublished => (
                SpiritErrorCode::Conflict,
                "chat_takeover_unpublished: the home did not accept this app as the session owner",
                Some(
                    "The chat stays read-only. Retry Take over; if it keeps failing, update StackSpirit and its agent.",
                ),
            ),
            Self::SessionMismatch => (
                SpiritErrorCode::Gate,
                "chat_not_mirrored: the attach grant named another session",
                Some("Re-open the orchestrator and use the mirrored chat session."),
            ),
            Self::LeaseLost => (
                SpiritErrorCode::Conflict,
                "chat_writer_lost: the session lease was replaced or disappeared",
                Some("Stay read-only, or take the session over again."),
            ),
            Self::ReadOnly => (
                SpiritErrorCode::Refused,
                "chat_read_only: this app does not hold the session writer lease",
                Some("Take over the session or use the surface that holds it."),
            ),
        };
        let error = SpiritError::new(code, message);
        match hint {
            Some(hint) => error.with_hint(hint),
            None => error,
        }
    }
}

impl fmt::Display for ChatWriterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.spirit().message)
    }
}

impl std::error::Error for ChatWriterError {}

impl From<ChatWriterError> for SpiritError {
    fn from(value: ChatWriterError) -> Self {
        value.spirit()
    }
}

impl ChatWriterReason {
    fn error(self) -> ChatWriterError {
        match self {
            Self::NodeHosted => ChatWriterError::NodeHosted,
            Self::StackspiritTooOld => ChatWriterError::StackspiritTooOld,
            Self::NotHome => ChatWriterError::NotHome,
            Self::OrchestratorStopped => ChatWriterError::OrchestratorStopped,
            Self::AttachRefused => ChatWriterError::AttachRefused,
            Self::AttachFailed | Self::Restoring => ChatWriterError::AttachFailed,
            Self::LeaseLost => ChatWriterError::LeaseLost,
            Self::SessionMismatch => ChatWriterError::SessionMismatch,
        }
    }
}

/// The state machine for one chat session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Unavailable(ChatWriterReason),
    Available,
    Attaching,
    Held,
    Releasing,
    Lost(ChatWriterReason),
}

impl Phase {
    fn view(self) -> ChatWriterView {
        match self {
            Self::Unavailable(reason) => ChatWriterView {
                state: ChatWriterState::Unavailable,
                can_take_over: false,
                can_release: false,
                reason: Some(reason),
            },
            Self::Available => ChatWriterView {
                state: ChatWriterState::Available,
                can_take_over: true,
                can_release: false,
                reason: None,
            },
            Self::Attaching => ChatWriterView {
                state: ChatWriterState::Attaching,
                can_take_over: false,
                can_release: false,
                reason: None,
            },
            Self::Held => ChatWriterView {
                state: ChatWriterState::Held,
                can_take_over: false,
                can_release: true,
                reason: None,
            },
            Self::Releasing => ChatWriterView {
                state: ChatWriterState::Releasing,
                can_take_over: false,
                can_release: false,
                reason: None,
            },
            Self::Lost(reason) => ChatWriterView {
                state: ChatWriterState::Lost,
                can_take_over: false,
                can_release: false,
                reason: Some(reason),
            },
        }
    }
}

struct WriterState {
    phase: Phase,
    /// The activity the app last reported; replayed to a lease that attaches later.
    activity: ChatActivity,
    /// The validated, available endpoint; never a lease.
    available: Option<ResolvedEndpoint>,
    /// The active grant endpoint while held, refreshed by the watch.
    active: Option<ResolvedEndpoint>,
    /// The last display-only owner seen by a probe or watch, so a lost lease can name
    /// the surface that replaced it without a surface id.
    last_owner: Option<ChatOwnershipView>,
    lease: Option<WriterLease>,
    /// True from construction until the first probe finishes when this install last held
    /// the session: the view reads "restoring" instead of offering a Take over.
    restoring: bool,
}

impl WriterState {
    fn new(restoring: bool) -> Self {
        Self {
            restoring,
            phase: Phase::Unavailable(ChatWriterReason::NotHome),
            available: None,
            active: None,
            last_owner: None,
            lease: None,
            activity: ChatActivity::Idle,
        }
    }

    fn view(&self) -> ChatWriterView {
        if self.restoring && self.phase != Phase::Held {
            return ChatWriterView {
                state: ChatWriterState::Attaching,
                can_take_over: false,
                can_release: false,
                reason: Some(ChatWriterReason::Restoring),
            };
        }
        self.phase.view()
    }

    /// Detects an attach child that exited without a release. The manager does not retry.
    fn refresh_exited(&mut self) {
        if self.phase != Phase::Held {
            return;
        }
        let exited = self.lease.as_mut().is_some_and(WriterLease::has_exited);
        if exited {
            self.phase = Phase::Lost(ChatWriterReason::LeaseLost);
            self.active = None;
            if let Some(mut lease) = self.lease.take() {
                lease.reap_in_background();
            }
        }
    }
}

/// A core-side observer for writer state transitions.
///
/// The chat provider installs one so a watcher loss can flip the owning session view to
/// `lost`, fence a running turn and backfill the log without a renderer round trip. The
/// callback sees only the safe [`ChatWriterView`]; it never receives a lease identity.
pub type WriterViewListener = Arc<dyn Fn(ChatWriterView) + Send + Sync>;

/// The core writer/lease manager for one chat session.
///
/// One instance owns at most one attach child. All transitions are serialised behind an
/// async mutex; a duplicate `take_over` returns the first operation's held state instead
/// of spawning a second child. The [`Drop`] implementation is a non-blocking safety net.
pub struct ChatWriter {
    target: WriterTarget,
    /// The native session adopted after the app recreated its session (ss-248). The lease
    /// is for the home session, so the writer keeps it across the adoption.
    adopted_native: Mutex<Option<String>>,
    config: ChatWriterConfig,
    resolver: StackspiritEndpointResolver,
    state: Mutex<WriterState>,
    op: tokio::sync::Mutex<()>,
    view_listener: Mutex<Option<WriterViewListener>>,
}

impl fmt::Debug for ChatWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock_state();
        f.debug_struct("ChatWriter")
            .field("orchestrator", &self.target.orchestrator)
            .field("session", &self.target.session)
            .field("state", &state.phase)
            .finish_non_exhaustive()
    }
}

impl Drop for ChatWriter {
    fn drop(&mut self) {
        // The lease owns the child; its Drop reaps without blocking this thread.
        let lease = match self.state.lock() {
            Ok(mut state) => state.lease.take(),
            Err(poisoned) => poisoned.into_inner().lease.take(),
        };
        drop(lease);
    }
}

impl ChatWriter {
    /// Builds a manager for one chat session. No child is spawned until `take_over`.
    #[must_use]
    pub fn new(target: WriterTarget, config: ChatWriterConfig) -> Self {
        let config_was_held = config.surface.was_held();
        let resolver = StackspiritEndpointResolver::with_env(config.child_environment.clone())
            .with_connected_agent_cell(config.connected_agent.clone());
        Self {
            target,
            adopted_native: Mutex::new(None),
            config,
            resolver,
            state: Mutex::new(WriterState::new(config_was_held)),
            op: tokio::sync::Mutex::new(()),
            view_listener: Mutex::new(None),
        }
    }

    /// Installs the core-side state observer. Later calls replace it.
    ///
    /// The listener runs outside the state lock and must not block; the chat provider
    /// only spawns the async view/fence work from it.
    pub fn set_view_listener(&self, listener: WriterViewListener) {
        *self
            .view_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    /// Publishes one safe transition to the installed observer, when any.
    fn publish_view(&self, view: ChatWriterView) {
        let listener = self
            .view_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(listener) = listener {
            listener(view);
        }
    }

    /// True when the manager was built for the same session and native log.
    #[must_use]
    pub fn matches_target(&self, target: &WriterTarget) -> bool {
        self.current_target().matches(target)
    }

    /// True when the manager serves the same orchestrator and home session, whatever
    /// native session it currently follows.
    #[must_use]
    pub fn same_home_session(&self, target: &WriterTarget) -> bool {
        self.target.orchestrator == target.orchestrator
            && self.target.session == target.session
            && self.target.expected_session_id == target.expected_session_id
    }

    /// Follows a recreated native session without releasing a held lease.
    pub fn adopt_native(&self, native: &str) {
        let mut adopted = match self.adopted_native.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *adopted = Some(native.to_owned());
    }

    fn current_target(&self) -> WriterTarget {
        let adopted = match self.adopted_native.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let mut target = self.target.clone();
        if let Some(native) = adopted {
            target.native_session_id = native;
        }
        target
    }

    /// The stable safe view. This also notices an attach child that exited unexpectedly.
    #[must_use]
    pub fn view(&self) -> ChatWriterView {
        let (view, changed) = {
            let mut state = self.lock_state();
            let before = state.phase;
            state.refresh_exited();
            (state.view(), state.phase != before)
        };
        if changed {
            self.publish_view(view);
        }
        view
    }

    /// Probes takeover eligibility without spawning an attach.
    ///
    /// The checks are the §3 contract: a usable `orchestrator attach` command, a
    /// co-located home-hosted endpoint, a live loopback URL/auth, the expected StackSpirit home
    /// session and the chat's native session. A held writer is left held.
    pub async fn probe(&self) -> ChatWriterView {
        let _op = self.op.lock().await;
        self.probe_locked().await
    }

    /// Attaches as the writer and returns the held view.
    ///
    /// `takeover` must be true only after the owner confirmed replacing a live holder;
    /// it is the only case that passes `--takeover`. A duplicate call never spawns a
    /// second child.
    pub async fn take_over(&self, takeover: bool) -> Result<ChatWriterView, ChatWriterError> {
        let _op = self.op.lock().await;
        self.take_over_locked(takeover).await
    }

    async fn take_over_locked(&self, takeover: bool) -> Result<ChatWriterView, ChatWriterError> {
        {
            let mut state = self.lock_state();
            state.refresh_exited();
            match state.phase {
                Phase::Held => return Ok(state.view()),
                Phase::Attaching | Phase::Releasing => return Ok(state.view()),
                _ => {}
            }
        }
        let endpoint = match self.ensure_available().await {
            Ok(endpoint) => endpoint,
            Err(error) => {
                let reason = error.reason().unwrap_or(ChatWriterReason::NotHome);
                self.set_unavailable(reason);
                return Err(error);
            }
        };
        let colocated = self.is_colocated(&endpoint);
        {
            let mut state = self.lock_state();
            state.phase = Phase::Attaching;
            state.available = Some(endpoint);
            state.active = None;
        }
        let attached = match self.spawn_attach(takeover, colocated).await {
            Ok((validated, lease)) if colocated => self.verify_published(validated, lease).await,
            other => other,
        };
        match attached {
            Ok((validated, lease)) => {
                let mut state = self.lock_state();
                state.phase = Phase::Held;
                state.available = Some(validated.endpoint.clone());
                state.active = Some(validated.endpoint);
                state.last_owner = None;
                if let Some(pump) = lease.stdin.as_ref()
                    && state.activity != ChatActivity::Idle
                {
                    pump.send_line(format!("activity {}\n", state.activity.as_str()));
                }
                state.lease = Some(lease);
                let view = state.view();
                drop(state);
                self.config.surface.mark_held();
                Ok(view)
            }
            Err(error) => {
                let phase = match error {
                    ChatWriterError::AttachConflict => Phase::Available,
                    ChatWriterError::AttachTimeout => Phase::Available,
                    ChatWriterError::NodeHosted => Phase::Unavailable(ChatWriterReason::NodeHosted),
                    ChatWriterError::NotHome => Phase::Unavailable(ChatWriterReason::NotHome),
                    ChatWriterError::OrchestratorStopped => {
                        Phase::Unavailable(ChatWriterReason::OrchestratorStopped)
                    }
                    ChatWriterError::StackspiritTooOld => {
                        Phase::Unavailable(ChatWriterReason::StackspiritTooOld)
                    }
                    ChatWriterError::AttachRefused => {
                        Phase::Unavailable(ChatWriterReason::AttachRefused)
                    }
                    ChatWriterError::SessionMismatch => {
                        Phase::Unavailable(ChatWriterReason::SessionMismatch)
                    }
                    ChatWriterError::LeaseLost => Phase::Lost(ChatWriterReason::LeaseLost),
                    ChatWriterError::HarnessNotWired
                    | ChatWriterError::WriterNotConfigured
                    | ChatWriterError::TakeoverUnpublished
                    | ChatWriterError::AttachFailed
                    | ChatWriterError::GrantRejected
                    | ChatWriterError::ReadOnly => {
                        Phase::Unavailable(ChatWriterReason::AttachFailed)
                    }
                };
                let mut state = self.lock_state();
                state.phase = phase;
                if phase == Phase::Available {
                    state.active = None;
                }
                Err(error)
            }
        }
    }

    /// Releases the lease and returns the safe view.
    ///
    /// Release is not Stop: a running turn may continue on the engine. A released
    /// writer returns to `available` so the owner can take over again.
    pub async fn release(&self) -> ChatWriterView {
        self.release_with(true).await
    }

    /// This install's stable surface id (the persisted one a relaunch reuses).
    #[must_use]
    pub fn config_surface_id(&self) -> String {
        self.config.surface.id()
    }

    /// Leaves the session because the app is quitting. Nothing is released: the attach child
    /// ends, the lease stays recorded and turns `stale`, and the held marker stays so the next
    /// launch reclaims the session. Only an explicit [`Self::release`] releases and clears it.
    pub async fn leave_on_exit(&self) -> ChatWriterView {
        self.release_with(false).await
    }

    /// Stores what the writer is doing (`idle`, `working`, `waiting`) on the home's lease.
    ///
    /// Queued to the attach child, which forwards it with its next heartbeat. A writer that
    /// holds nothing ignores it.
    pub fn set_activity(&self, activity: ChatActivity) {
        let mut state = self.lock_state();
        state.activity = activity;
        if let Some(lease) = state.lease.as_ref()
            && let Some(pump) = lease.stdin.as_ref()
        {
            pump.send_line(format!("activity {}\n", activity.as_str()));
        }
    }

    async fn release_with(&self, explicit: bool) -> ChatWriterView {
        let _op = self.op.lock().await;
        if explicit {
            self.config.surface.clear_held();
        }
        let (lease, lost) = {
            let mut state = self.lock_state();
            state.refresh_exited();
            let lost = matches!(state.phase, Phase::Lost(_));
            if !matches!(state.phase, Phase::Held | Phase::Lost(_)) {
                return state.view();
            }
            let lease = state.lease.take();
            if lease.is_some() {
                state.phase = Phase::Releasing;
            }
            (lease, lost)
        };
        if let Some(lease) = lease {
            let colocated = lease.colocated;
            lease.release(self.config.release_timeout).await;
            // Closing the child only leaves the lease. An explicit Release, on a lease this
            // surface still holds, is a separate command.
            if explicit && !lost {
                self.run_release_command(colocated).await;
            }
        }
        let mut state = self.lock_state();
        state.active = None;
        state.last_owner = None;
        state.phase = if lost {
            Phase::Lost(ChatWriterReason::LeaseLost)
        } else {
            Phase::Available
        };
        state.view()
    }

    /// Runs `orchestrator release <name>` (or its `agent` form for a co-located node
    /// orchestrator): the only path that clears the owner. Failures are swallowed; the lease
    /// then simply stays recorded and turns stale.
    async fn run_release_command(&self, colocated: bool) {
        let Ok(program) = self.config.child_environment.engine_program() else {
            return;
        };
        let mut command = Command::new(program);
        command.arg("--json");
        if colocated {
            command.arg("agent");
        }
        command
            .args(["orchestrator", "release", self.target.orchestrator.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        self.config.child_environment.apply(&mut command);
        let Ok(mut child) = command.spawn() else {
            return;
        };
        if tokio::time::timeout(self.config.release_timeout, child.wait())
            .await
            .is_err()
        {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(FORCE_WAIT, child.wait()).await;
        }
    }

    /// Checks the authoritative endpoint once (the pre-send/focus check).
    ///
    /// A transient command failure is retried once after 2 s. Two failures, a different
    /// owner, a stopped endpoint or a vanished record is terminal for this grant: the
    /// child is released and the state becomes `lost`.
    pub async fn check_lease(&self) -> ChatWriterView {
        let _op = self.op.lock().await;
        self.check_lease_locked().await
    }

    /// The unlocked lease check shared by [`Self::check_lease`], the watcher and a held
    /// [`Self::probe`] (the focus/resume path). The caller holds the operation mutex.
    async fn check_lease_locked(&self) -> ChatWriterView {
        let (surface_id, expected_session_id, colocated) = {
            let mut state = self.lock_state();
            state.refresh_exited();
            if state.phase != Phase::Held {
                return state.view();
            }
            let Some(lease) = state.lease.as_ref() else {
                return state.view();
            };
            (
                lease.surface_id.clone(),
                self.target.expected_session_id.clone(),
                lease.colocated,
            )
        };
        let mut attempts = 0_u8;
        loop {
            attempts = attempts.saturating_add(1);
            let fetched = if colocated {
                self.watch_colocated(&expected_session_id).await
            } else {
                self.resolver
                    .watch_endpoint(&self.target.orchestrator, &expected_session_id, &surface_id)
                    .await
            };
            match fetched {
                Ok(endpoint) => {
                    let observed = endpoint.owner.as_ref().map(|owner| self.owner_view(owner));
                    // A lease that is still ours but stale (for example after a long
                    // sleep) must be released, not extended: a reissue is a new attach.
                    let stale = endpoint
                        .owner
                        .as_ref()
                        .and_then(|owner| owner.state.as_deref())
                        .is_some_and(|state| matches!(state, "stale" | "expired"));
                    let still_owner = endpoint.access == EndpointAccessWire::Owner
                        && !stale
                        && endpoint.session_id == self.target.expected_session_id;
                    if still_owner {
                        // A recreated app session (restart, resume) keeps the lease: the
                        // lease belongs to the home session, so follow the reported id.
                        if let Some(native) = endpoint.native_session_id.as_deref()
                            && native != self.current_target().native_session_id
                        {
                            self.adopt_native(native);
                        }
                        let mut state = self.lock_state();
                        if state.phase == Phase::Held {
                            state.active = Some(endpoint);
                            return state.view();
                        }
                        return state.view();
                    }
                    {
                        let mut state = self.lock_state();
                        state.last_owner = observed;
                    }
                    return self.lose(ChatWriterReason::LeaseLost).await;
                }
                Err(reason) => {
                    let terminal = match reason {
                        ChatWriterReason::NodeHosted => Some(ChatWriterReason::NodeHosted),
                        ChatWriterReason::NotHome => Some(ChatWriterReason::NotHome),
                        ChatWriterReason::OrchestratorStopped => {
                            Some(ChatWriterReason::OrchestratorStopped)
                        }
                        ChatWriterReason::SessionMismatch => {
                            Some(ChatWriterReason::SessionMismatch)
                        }
                        _ => None,
                    };
                    if let Some(reason) = terminal {
                        return self.lose(reason).await;
                    }
                    if attempts >= 2 {
                        return self.lose(ChatWriterReason::LeaseLost).await;
                    }
                    tokio::time::sleep(self.config.watch_retry_delay).await;
                }
            }
        }
    }

    /// Re-reads the local agent endpoint for a held co-located lease.
    ///
    /// The agent owns the node-local lease through its attach child, so a replaced lease
    /// ends that child (caught by `refresh_exited`). This read only validates the live
    /// session and picks up a restarted engine's loopback URL and auth. A failed local
    /// read is transient, so it is retried once before the lease is declared lost.
    async fn watch_colocated(
        &self,
        expected_session_id: &str,
    ) -> Result<ResolvedEndpoint, ChatWriterReason> {
        self.resolver
            .probe_endpoint(&self.target.orchestrator, Some(expected_session_id))
            .await
            .map(|mut endpoint| {
                endpoint.access = EndpointAccessWire::Owner;
                endpoint
            })
            .map_err(|reason| match reason {
                ChatWriterReason::NotHome => ChatWriterReason::AttachFailed,
                other => other,
            })
    }

    /// Starts the held-lease watcher. It holds only a weak reference, so dropping the
    /// manager ends the watch instead of keeping it alive.
    pub fn start_watcher(self: &Arc<Self>) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let interval = self.config.watch_interval;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(writer) = weak.upgrade() else {
                    return;
                };
                if writer.view().state == ChatWriterState::Held {
                    // A lost/replaced lease is terminal for this grant; a later explicit
                    // takeover is a new grant and the next tick watches it.
                    let _ = writer.check_lease().await;
                }
            }
        });
    }

    /// The active grant endpoint while held; core-only.
    #[must_use]
    pub(crate) fn endpoint_snapshot(&self) -> Option<ResolvedEndpoint> {
        let mut state = self.lock_state();
        state.refresh_exited();
        if state.phase == Phase::Held {
            state.active.clone()
        } else {
            None
        }
    }

    /// The display-only owner produced by the held grant; core-only accessor.
    #[must_use]
    pub(crate) fn ownership(&self) -> Option<ChatOwnershipView> {
        let mut state = self.lock_state();
        state.refresh_exited();
        if state.phase != Phase::Held {
            return None;
        }
        state.lease.as_ref().map(|lease| lease.ownership.clone())
    }

    /// The last display-only owner seen by a probe or watch.
    ///
    /// After another surface replaces the lease, this names the new owner without a
    /// surface id. It is `None` when no owner was reported.
    #[must_use]
    pub fn observed_ownership(&self) -> Option<ChatOwnershipView> {
        let mut state = self.lock_state();
        state.refresh_exited();
        state.last_owner.clone()
    }

    async fn probe_locked(&self) -> ChatWriterView {
        let view = self.probe_unmarked().await;
        let mut state = self.lock_state();
        if state.restoring {
            state.restoring = false;
            return state.view();
        }
        view
    }

    /// True when this install held the session before and the home would let it back in:
    /// no owner, or a row for this same surface. Another surface's row never qualifies.
    fn reclaimable(&self, endpoint: &ResolvedEndpoint) -> bool {
        // Only the first probe of this process reclaims; a lease lost while running (another
        // writer, a stale window) is never silently taken back.
        if !self.lock_state().restoring || !self.config.surface.was_held() {
            return false;
        }
        match endpoint.owner.as_ref() {
            None => true,
            Some(owner) => owner.surface_id.as_deref() == Some(self.config.surface.id().as_str()),
        }
    }

    async fn probe_unmarked(&self) -> ChatWriterView {
        let held = {
            let mut state = self.lock_state();
            state.refresh_exited();
            state.phase == Phase::Held
        };
        if held {
            // Focus/resume/reconnect: re-resolve the home endpoint with this surface id.
            // A still-owned lease keeps the grant and picks up a restarted engine's new
            // loopback URL/auth; anything else is terminal for this grant.
            return self.check_lease_locked().await;
        }
        match self.probe_inner().await {
            Ok(endpoint) => {
                if self.owns_live_lease(&endpoint) {
                    // The home says this app install already owns the session (a restart or
                    // a crashed attach): re-attach with the same surface, no Take over.
                    {
                        let mut state = self.lock_state();
                        state.available = Some(endpoint.clone());
                        state.phase = Phase::Available;
                    }
                    let adopted = match self.take_over_locked(false).await {
                        Err(ChatWriterError::AttachConflict) => self.take_over_locked(true).await,
                        other => other,
                    };
                    if let Ok(view) = adopted {
                        return view;
                    }
                }
                if self.reclaimable(&endpoint) {
                    // Quit while holding, not released: take the session back, no click.
                    {
                        let mut state = self.lock_state();
                        state.available = Some(endpoint.clone());
                        state.phase = Phase::Available;
                    }
                    if let Ok(view) = self.take_over_locked(true).await {
                        return view;
                    }
                }
                let mut state = self.lock_state();
                state.available = Some(endpoint.clone());
                state.active = None;
                state.last_owner = endpoint.owner.as_ref().map(|owner| self.owner_view(owner));
                state.phase = Phase::Available;
                state.view()
            }
            Err(reason) => {
                self.set_unavailable(reason);
                self.view()
            }
        }
    }

    async fn probe_inner(&self) -> Result<ResolvedEndpoint, ChatWriterReason> {
        if !valid_orchestrator_name(&self.target.orchestrator) {
            return Err(ChatWriterReason::NotHome);
        }
        let endpoint = self
            .resolver
            .probe_endpoint(
                &self.target.orchestrator,
                Some(&self.target.expected_session_id),
            )
            .await?;
        self.validate_probe(&endpoint)?;
        self.probe_attach_command(self.is_colocated(&endpoint))
            .await?;
        Ok(endpoint)
    }

    /// True when this co-located endpoint's live owner is this install's own surface.
    fn owns_live_lease(&self, endpoint: &ResolvedEndpoint) -> bool {
        if !self.is_colocated(endpoint) {
            return false;
        }
        let own = self.config.surface.id();
        endpoint.owner.as_ref().is_some_and(|owner| {
            owner.kind.eq_ignore_ascii_case("desktop")
                && owner.surface_id.as_deref() == Some(own.as_str())
                && !matches!(owner.state.as_deref(), Some("stale" | "expired"))
        })
    }

    /// The display view of an owner; another desktop surface is an "other window".
    fn owner_view(&self, owner: &SessionOwnerWire) -> ChatOwnershipView {
        let mut view = owner.display_view();
        self.config
            .surface
            .mark_other_window(owner.surface_id.as_deref(), &mut view);
        view
    }

    /// True when the endpoint is a node-hosted orchestrator on this app's own machine.
    fn is_colocated(&self, endpoint: &ResolvedEndpoint) -> bool {
        endpoint.location == "node"
            && classify_node_locality(
                self.config.connected_agent.get().as_ref(),
                endpoint.node.as_deref(),
            ) == NodeLocality::CoLocated
    }

    fn validate_probe(&self, endpoint: &ResolvedEndpoint) -> Result<(), ChatWriterReason> {
        if endpoint.location != "home" && !self.is_colocated(endpoint) {
            return Err(ChatWriterReason::NodeHosted);
        }
        if endpoint.session_id != self.target.expected_session_id {
            return Err(ChatWriterReason::SessionMismatch);
        }
        if endpoint.native_session_id.as_deref()
            != Some(self.current_target().native_session_id.as_str())
        {
            return Err(ChatWriterReason::SessionMismatch);
        }
        if endpoint.auth.is_none() {
            return Err(ChatWriterReason::OrchestratorStopped);
        }
        Ok(())
    }

    async fn probe_attach_command(&self, colocated: bool) -> Result<(), ChatWriterReason> {
        let program = self
            .config
            .child_environment
            .engine_program()
            .map_err(|_| ChatWriterReason::AttachFailed)?;
        let mut command = Command::new(program);
        if colocated {
            command.arg("agent");
        }
        command
            .args(["orchestrator", "attach", "--help"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        self.config.child_environment.apply(&mut command);
        let mut child = command
            .spawn()
            .map_err(|_| ChatWriterReason::AttachFailed)?;
        match tokio::time::timeout(self.config.probe_timeout, child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) if status.code() == Some(2) => Err(ChatWriterReason::StackspiritTooOld),
            _ => Err(ChatWriterReason::AttachFailed),
        }
    }

    async fn ensure_available(&self) -> Result<ResolvedEndpoint, ChatWriterError> {
        let available = {
            let mut state = self.lock_state();
            state.refresh_exited();
            match state.phase {
                Phase::Available => state.available.clone(),
                _ => None,
            }
        };
        if let Some(endpoint) = available {
            return Ok(endpoint);
        }
        match self.probe_inner().await {
            Ok(endpoint) => {
                let mut state = self.lock_state();
                state.available = Some(endpoint.clone());
                Ok(endpoint)
            }
            Err(reason) => Err(reason.error()),
        }
    }

    async fn spawn_attach(
        &self,
        takeover: bool,
        colocated: bool,
    ) -> Result<(ValidatedGrant, WriterLease), ChatWriterError> {
        let result = self.spawn_attach_traced(takeover, colocated).await;
        match &result {
            Ok((validated, _)) => diag::record_takeover(&format!(
                "takeover_grant surface={} kind={} label={} epoch={} publish={}",
                diag::surface_prefix(&validated.surface_id),
                validated.ownership.kind,
                validated.ownership.label.as_deref().unwrap_or("-"),
                validated
                    .epoch
                    .map_or_else(|| "-".to_owned(), |e| e.to_string()),
                validated.publish.as_deref().unwrap_or("-"),
            )),
            Err(error) => diag::record_takeover(&format!(
                "takeover_failure colocated={colocated} error={}",
                error
                    .spirit()
                    .message
                    .split(':')
                    .next()
                    .unwrap_or("unknown"),
            )),
        }
        result
    }

    async fn spawn_attach_traced(
        &self,
        takeover: bool,
        colocated: bool,
    ) -> Result<(ValidatedGrant, WriterLease), ChatWriterError> {
        let program = self
            .config
            .child_environment
            .engine_program()
            .map_err(|_| ChatWriterError::AttachFailed)?;
        let holder = self.config.holder.trim();
        if holder.is_empty() || holder.len() > 64 || holder.chars().any(char::is_control) {
            return Err(ChatWriterError::AttachFailed);
        }
        let mut command = Command::new(program);
        // A co-located node orchestrator attaches through this machine's agent. The app
        // names its own surface; the agent holds a node-local lease and no token exists.
        let surface = colocated.then(|| self.config.surface.id());
        if let Some(surface) = surface.as_deref() {
            command.args([
                "--json",
                "agent",
                "orchestrator",
                "attach",
                self.target.orchestrator.as_str(),
                "--surface",
                surface,
            ]);
        } else {
            command.args([
                "--json",
                "orchestrator",
                "attach",
                self.target.orchestrator.as_str(),
                "--holder",
                holder,
            ]);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(label) = self.surface_label() {
            command.args(["--label", label.as_str()]);
        }
        if takeover {
            command.arg("--takeover");
        }
        self.config.child_environment.apply(&mut command);
        if diag::enabled() {
            let argv: Vec<String> = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .scan(false, |after_surface, arg| {
                    let shown = if *after_surface {
                        diag::surface_prefix(&arg)
                    } else {
                        arg.clone()
                    };
                    *after_surface = arg == "--surface";
                    Some(shown)
                })
                .collect();
            diag::record_takeover(&format!(
                "takeover_spawn program={} argv={} colocated={colocated} takeover={takeover}",
                command.as_std().get_program().to_string_lossy(),
                argv.join(" "),
            ));
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                diag::record_takeover(&format!("takeover_spawn_error kind={:?}", error.kind()));
                return Err(ChatWriterError::AttachFailed);
            }
        };
        let stdin = child.stdin.take().ok_or(ChatWriterError::AttachFailed)?;
        let stdout = child.stdout.take().ok_or(ChatWriterError::AttachFailed)?;
        let stderr = child.stderr.take().ok_or(ChatWriterError::AttachFailed)?;
        let (stderr_buffer, stderr_task) = spawn_stderr_drain(stderr);
        let outcome = tokio::time::timeout(self.config.attach_timeout, read_attach(stdout)).await;
        let read = match outcome {
            Ok(Ok(read)) => read,
            Ok(Err(error)) => {
                let error = classify_attach_failure(&mut child, error).await;
                reap_attaching(
                    &mut child,
                    stdin,
                    stderr_task,
                    self.config.attach_drain_timeout,
                )
                .await;
                trace_child(&mut child, &stderr_buffer);
                return Err(error);
            }
            Err(_) => {
                reap_attaching(
                    &mut child,
                    stdin,
                    stderr_task,
                    self.config.attach_drain_timeout,
                )
                .await;
                trace_child(&mut child, &stderr_buffer);
                return Err(ChatWriterError::AttachTimeout);
            }
        };
        let grant = match read {
            AttachRead::Grant(grant) => *grant,
            AttachRead::Error(error) => {
                reap_attaching(
                    &mut child,
                    stdin,
                    stderr_task,
                    self.config.attach_drain_timeout,
                )
                .await;
                trace_child(&mut child, &stderr_buffer);
                return Err(error);
            }
        };
        let validated = match validate_grant(grant, &self.current_target(), surface.as_deref()) {
            Ok(validated) => validated,
            Err(error) => {
                reap_attaching(
                    &mut child,
                    stdin,
                    stderr_task,
                    self.config.attach_drain_timeout,
                )
                .await;
                trace_child(&mut child, &stderr_buffer);
                return Err(error);
            }
        };
        let lease = WriterLease {
            child: Some(child),
            stdin: Some(spawn_stdin_pump(stdin)),
            stderr: stderr_buffer,
            stderr_task: Some(stderr_task),
            surface_id: validated.surface_id.clone(),
            ownership: validated.ownership.clone(),
            colocated,
        };
        Ok((validated, lease))
    }

    /// Proves the home accepted this surface before the view may say it is writable.
    ///
    /// The node-local grant describes the owner the agent *intended*; it is printed even
    /// when the home publish fell back. So the grant's `publish` marker and a fresh read
    /// of the endpoint's owner must both say this surface is the `desktop` owner.
    async fn verify_published(
        &self,
        validated: ValidatedGrant,
        lease: WriterLease,
    ) -> Result<(ValidatedGrant, WriterLease), ChatWriterError> {
        let marker_ok = validated
            .publish
            .as_deref()
            .is_none_or(|publish| publish == "published");
        let observed = self
            .resolver
            .probe_endpoint(
                &self.target.orchestrator,
                Some(&self.target.expected_session_id),
            )
            .await
            .ok()
            .and_then(|endpoint| endpoint.owner);
        let accepted = marker_ok
            && observed.as_ref().is_some_and(|owner| {
                owner.kind.eq_ignore_ascii_case("desktop")
                    && owner
                        .surface_id
                        .as_deref()
                        .is_none_or(|surface| surface == validated.surface_id)
            });
        diag::record_takeover(&format!(
            "takeover_verify publish={} home_owner_kind={} home_owner_label={} accepted={accepted}",
            validated.publish.as_deref().unwrap_or("-"),
            observed
                .as_ref()
                .map_or("none", |owner| owner.kind.as_str()),
            observed
                .as_ref()
                .and_then(|owner| owner.label.as_deref())
                .unwrap_or("-"),
        ));
        if accepted {
            return Ok((validated, lease));
        }
        // Never keep a lease the home does not honour: one writer, no silent divergence.
        lease.release(self.config.release_timeout).await;
        Err(ChatWriterError::TakeoverUnpublished)
    }

    fn surface_label(&self) -> Option<String> {
        if let Some(label) = &self.config.label {
            return safe_label(label);
        }
        self.target
            .node
            .as_deref()
            .and_then(safe_detail)
            .map(|node| safe_label(&format!("StackSpirit Desktop · {node}")).unwrap_or_default())
            .filter(|label| !label.is_empty())
    }

    async fn lose(&self, reason: ChatWriterReason) -> ChatWriterView {
        let (view, lease) = {
            let mut state = self.lock_state();
            state.phase = Phase::Lost(reason);
            state.active = None;
            (state.view(), state.lease.take())
        };
        if let Some(lease) = lease {
            lease.release(self.config.release_timeout).await;
        }
        // The chat provider uses this to flip the session view read-only and fence a
        // running turn; a raw view consumer never sees a lease identity.
        self.publish_view(view);
        view
    }

    fn set_unavailable(&self, reason: ChatWriterReason) {
        let mut state = self.lock_state();
        state.phase = Phase::Unavailable(reason);
        state.available = None;
        state.active = None;
    }

    fn lock_state(&self) -> MutexGuard<'_, WriterState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A validated grant, with the token already dropped.
struct ValidatedGrant {
    surface_id: String,
    /// The agent's publish outcome (`published`, `no_agent`, `not_held`), when reported.
    publish: Option<String>,
    epoch: Option<u64>,
    endpoint: ResolvedEndpoint,
    ownership: ChatOwnershipView,
}

/// The one-time document `stackspirit orchestrator attach --json` prints.
#[derive(Deserialize)]
struct WriterGrant {
    surface_id: String,
    /// Home grants carry a one-time token; a co-located node grant carries none.
    #[serde(default)]
    token: Option<String>,
    owner: GrantOwner,
    endpoint: GrantEndpoint,
    /// Whether the agent published the owner to the home (absent on older agents).
    #[serde(default)]
    publish: Option<String>,
}

impl fmt::Debug for WriterGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterGrant")
            .field("surface_id", &"[redacted]")
            .field("token", &"[redacted]")
            .field("owner", &"[redacted]")
            .field("endpoint", &"[redacted]")
            .finish()
    }
}

#[derive(Deserialize)]
struct GrantOwner {
    session_id: String,
    #[serde(default)]
    surface_id: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    holder: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    activity: Option<String>,
    #[serde(default)]
    epoch: Option<u64>,
}

#[derive(Deserialize)]
struct GrantEndpoint {
    name: String,
    app: String,
    session_id: String,
    location: String,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    native_session_id: Option<String>,
    #[serde(default)]
    auth: Option<AuthDocument>,
    #[serde(default)]
    access: Option<String>,
}

#[derive(Deserialize)]
struct ErrorDocument {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AttachDocument {
    Error(ErrorDocument),
    Grant(Box<WriterGrant>),
}

enum AttachRead {
    Grant(Box<WriterGrant>),
    Error(ChatWriterError),
}

/// Reads one complete JSON document without waiting for EOF.
///
/// StackSpirit pretty-prints the grant and keeps stdout open while it waits on stdin, so the
/// reader stops as soon as one complete value parses. The raw buffer is zeroized.
async fn read_attach(mut stdout: ChildStdout) -> Result<AttachRead, ChatWriterError> {
    let mut buffer = Zeroizing::new(Vec::with_capacity(1024));
    let mut chunk = [0_u8; 4096];
    loop {
        let read = stdout
            .read(&mut chunk)
            .await
            .map_err(|_| ChatWriterError::AttachFailed)?;
        if read == 0 {
            if buffer.is_empty() {
                return Err(ChatWriterError::AttachFailed);
            }
            return parse_attach(&buffer);
        }
        if buffer.len() + read > MAX_GRANT_DOCUMENT {
            return Err(ChatWriterError::AttachFailed);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if serde_json::from_slice::<IgnoredAny>(&buffer).is_ok() {
            return parse_attach(&buffer);
        }
    }
}

fn parse_attach(bytes: &[u8]) -> Result<AttachRead, ChatWriterError> {
    match serde_json::from_slice::<AttachDocument>(bytes) {
        Ok(AttachDocument::Grant(grant)) => Ok(AttachRead::Grant(grant)),
        Ok(AttachDocument::Error(error)) => {
            let classified = match error.error.kind.as_deref() {
                Some("conflict") => ChatWriterError::AttachConflict,
                Some("refused" | "guard") => ChatWriterError::AttachRefused,
                Some("not_found") => ChatWriterError::NotHome,
                Some("invalid_input") => ChatWriterError::StackspiritTooOld,
                _ => ChatWriterError::AttachFailed,
            };
            Ok(AttachRead::Error(classified))
        }
        Err(_) => Err(ChatWriterError::AttachFailed),
    }
}

/// Validates one attach grant and drops its token.
///
/// `expected_surface` is `Some` for a co-located node attach: the app named the surface
/// itself, so the grant must echo it, may omit the token and may report `location: node`.
fn validate_grant(
    grant: WriterGrant,
    target: &WriterTarget,
    expected_surface: Option<&str>,
) -> Result<ValidatedGrant, ChatWriterError> {
    let WriterGrant {
        surface_id,
        token,
        owner,
        endpoint,
        publish,
    } = grant;
    let colocated = expected_surface.is_some();
    let token = token.map(Zeroizing::new);
    let token_ok = match token.as_ref() {
        Some(token) => {
            !token.is_empty()
                && token.chars().count() <= MAX_TOKEN_CHARS
                && !token.chars().any(char::is_control)
        }
        None => colocated,
    };
    if !valid_surface_id(&surface_id)
        || !token_ok
        || expected_surface.is_some_and(|expected| expected != surface_id)
    {
        return Err(ChatWriterError::GrantRejected);
    }
    drop(token);
    if owner.session_id != target.expected_session_id {
        return Err(ChatWriterError::SessionMismatch);
    }
    if let Some(owner_surface) = owner.surface_id.as_deref()
        && owner_surface != surface_id
    {
        return Err(ChatWriterError::GrantRejected);
    }
    if endpoint.name != target.orchestrator {
        return Err(ChatWriterError::GrantRejected);
    }
    if !endpoint.app.eq_ignore_ascii_case("opencode") {
        return Err(ChatWriterError::HarnessNotWired);
    }
    if endpoint.location != "home" && !(colocated && endpoint.location == "node") {
        return Err(if endpoint.location == "node" {
            ChatWriterError::NodeHosted
        } else {
            ChatWriterError::GrantRejected
        });
    }
    if endpoint.access.as_deref() != Some("owner") {
        return Err(ChatWriterError::GrantRejected);
    }
    if endpoint.session_id != target.expected_session_id {
        return Err(ChatWriterError::SessionMismatch);
    }
    if endpoint.native_session_id.as_deref() != Some(target.native_session_id.as_str()) {
        return Err(ChatWriterError::SessionMismatch);
    }
    let Some(url) = endpoint.url.as_deref() else {
        return Err(ChatWriterError::GrantRejected);
    };
    let Some((host, port)) = parse_loopback_url(url) else {
        return Err(ChatWriterError::GrantRejected);
    };
    let Some(auth) = endpoint.auth else {
        return Err(ChatWriterError::GrantRejected);
    };
    let auth = auth
        .into_auth(&target.orchestrator)
        .map_err(|_| ChatWriterError::GrantRejected)?;
    let owner_wire = SessionOwnerWire {
        surface_id: owner.surface_id,
        kind: owner.kind,
        label: owner.label,
        holder: owner.holder,
        node: owner.node,
        mode: owner.mode,
        state: owner.state,
        activity: owner.activity,
    };
    let epoch = owner.epoch;
    let ownership = owner_wire.display_view();
    let resolved = ResolvedEndpoint {
        name: endpoint.name,
        app: endpoint.app,
        session_id: endpoint.session_id,
        location: endpoint.location,
        node: endpoint.node,
        state: endpoint.state,
        host,
        port,
        native_session_id: endpoint.native_session_id,
        owner: Some(owner_wire),
        access: EndpointAccessWire::Owner,
        workspace: None,
        auth: Some(auth),
    };
    Ok(ValidatedGrant {
        surface_id,
        publish,
        epoch,
        endpoint: resolved,
        ownership,
    })
}

fn safe_label(label: &str) -> Option<String> {
    let label = crate::error::redact(label);
    let label: String = label
        .chars()
        .filter(|character| !character.is_control())
        .take(128)
        .collect();
    let label = label.trim();
    (!label.is_empty()).then(|| label.to_owned())
}

fn safe_detail(value: &str) -> Option<String> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(value.to_owned())
}

/// The live attach child and its one-time grant.
///
/// The child holds the only live lease token. This struct stores the surface id and the
/// grant endpoint for the watch and read path, but never the token.
struct WriterLease {
    child: Option<Child>,
    stdin: Option<StdinPump>,
    stderr: Arc<Mutex<BoundedText>>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
    surface_id: String,
    ownership: ChatOwnershipView,
    /// True for a node-local lease: there is no home to ask, so the watch re-reads the
    /// local agent endpoint and a replaced lease ends the attach child.
    colocated: bool,
}

impl fmt::Debug for WriterLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterLease")
            .field("surface_id", &"[redacted]")
            .field("endpoint", &"[redacted]")
            .field(
                "stderr_chars",
                &self.stderr.lock().map(|text| text.len()).unwrap_or(0),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for WriterLease {
    fn drop(&mut self) {
        self.reap_in_background();
    }
}

impl WriterLease {
    fn has_exited(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
    }

    /// Closes stdin, waits for a graceful exit, then forces the child. The lease is
    /// consumed so a second release is impossible.
    async fn release(mut self, timeout: Duration) {
        if let Some(stdin) = self.stdin.take() {
            drop(stdin);
        }
        if let Some(mut child) = self.child.take() {
            match tokio::time::timeout(timeout, child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(FORCE_WAIT, child.wait()).await;
                }
            }
        }
        if let Some(task) = self.stderr_task.take() {
            task.abort();
        }
    }

    /// The non-blocking safety net used by `Drop` and a lazy lost-lease check.
    fn reap_in_background(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        drop(self.stdin.take());
        // Keep the stderr drain alive until the child exits. Closing the read end first
        // can give the child SIGPIPE before it reaches its own release path.
        drop(self.stderr_task.take());
        let _ = std::thread::spawn(move || {
            // The Drop path is a safety net, not the primary release. Give a healthy
            // child a little longer than the held-release budget, then force it.
            for _ in 0..50 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(REAP_SLICE);
            }
            let _ = child.start_kill();
            for _ in 0..10 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(REAP_SLICE);
            }
        });
    }
}

/// Uses the exit class when a failed attach printed no error document.
async fn classify_attach_failure(child: &mut Child, error: ChatWriterError) -> ChatWriterError {
    if error != ChatWriterError::AttachFailed {
        return error;
    }
    for _ in 0..5 {
        if let Ok(Some(status)) = child.try_wait() {
            return match status.code() {
                Some(2) => ChatWriterError::StackspiritTooOld,
                Some(4) => ChatWriterError::AttachConflict,
                Some(5) => ChatWriterError::AttachRefused,
                _ => ChatWriterError::AttachFailed,
            };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ChatWriterError::AttachFailed
}

/// The attach child's stdin, owned by a task so activity lines can be queued without awaiting.
///
/// Dropping it ends the task and closes the child's stdin. Since ss-272 that is a plain
/// leave: the attach keeps the lease recorded (it turns stale), it does not release.
struct StdinPump(tokio::sync::mpsc::UnboundedSender<String>);

impl StdinPump {
    fn send_line(&self, line: String) {
        let _ = self.0.send(line);
    }
}

fn spawn_stdin_pump(mut stdin: ChildStdin) -> StdinPump {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        while let Some(line) = receiver.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    StdinPump(sender)
}

/// Closes stdin and reaps a child that never produced a usable grant.
async fn reap_attaching(
    child: &mut Child,
    stdin: ChildStdin,
    stderr_task: tokio::task::JoinHandle<()>,
    timeout: Duration,
) {
    drop(stdin);
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(FORCE_WAIT, child.wait()).await;
        }
    }
    stderr_task.abort();
}

fn spawn_stderr_drain(
    mut stderr: ChildStderr,
) -> (Arc<Mutex<BoundedText>>, tokio::task::JoinHandle<()>) {
    let buffer = Arc::new(Mutex::new(BoundedText::default()));
    let task_buffer = Arc::clone(&buffer);
    let task = tokio::spawn(async move {
        let mut chunk = [0_u8; 1024];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let mut text = task_buffer.lock().unwrap_or_else(PoisonError::into_inner);
                    text.push(&chunk[..read]);
                }
            }
        }
    });
    (buffer, task)
}

/// Records the attach child's exit status and the first stderr lines (already redacted).
fn trace_child(child: &mut Child, stderr: &Arc<Mutex<BoundedText>>) {
    if !diag::enabled() {
        return;
    }
    let status = match child.try_wait() {
        Ok(Some(status)) => format!("{status}"),
        Ok(None) => "running".to_owned(),
        Err(_) => "unknown".to_owned(),
    };
    let text = stderr.lock().unwrap_or_else(PoisonError::into_inner);
    let lines: Vec<&str> = text.text.lines().take(3).collect();
    diag::record_takeover(&format!(
        "takeover_child exit={status} stderr={}",
        lines.join(" | ")
    ));
}

/// A bounded, core-only stderr buffer. It is never rendered or serialized.
#[derive(Default)]
struct BoundedText {
    text: String,
}

impl BoundedText {
    fn push(&mut self, bytes: &[u8]) {
        let chunk = String::from_utf8_lossy(bytes);
        let chunk = crate::error::redact(&chunk);
        for character in chunk.chars() {
            if self.text.chars().count() >= MAX_STDERR_CHARS {
                break;
            }
            self.text.push(character);
        }
        while self.text.lines().count() > MAX_STDERR_LINES {
            let Some(newline) = self.text.find('\n') else {
                break;
            };
            self.text.drain(..=newline);
        }
    }

    fn len(&self) -> usize {
        self.text.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> WriterTarget {
        WriterTarget::new(
            "global",
            ChatSessionId::Global,
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "ses_fake_native",
        )
    }

    #[test]
    fn writer_view_never_carries_a_token_or_transport_value() {
        // A private identity directory keeps the view independent of this machine's real
        // `~/.stackspirit/surface.json` (a held marker there would read as restoring).
        let identity = tempfile::tempdir().expect("identity dir");
        let writer = ChatWriter::new(
            target(),
            ChatWriterConfig::new().with_surface_dir(identity.path()),
        );
        let debug = format!("{writer:?}");
        for forbidden in [
            "token",
            "surface",
            "ses_fake_native",
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
        ] {
            assert!(
                !debug.contains(forbidden),
                "writer Debug leaked {forbidden}"
            );
        }
        let view = writer.view();
        assert_eq!(view.state, ChatWriterState::Unavailable);
        assert!(!view.can_take_over);
        assert!(!view.can_release);
    }

    #[test]
    fn grant_debug_and_validation_drop_the_canary_token() {
        let canary = "fake-lease-canary-debug";
        let grant = WriterGrant {
            surface_id: "surf_fake_current".to_owned(),
            token: Some(canary.to_owned()),
            owner: GrantOwner {
                session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
                surface_id: Some("surf_fake_current".to_owned()),
                kind: "desktop_ui".to_owned(),
                label: None,
                holder: Some("stackspirit".to_owned()),
                node: None,
                mode: None,
                state: None,
                activity: None,
                epoch: None,
            },
            publish: None,
            endpoint: GrantEndpoint {
                name: "global".to_owned(),
                app: "opencode".to_owned(),
                session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
                location: "home".to_owned(),
                node: None,
                state: "running".to_owned(),
                url: Some("http://127.0.0.1:1".to_owned()),
                native_session_id: Some("ses_fake_native".to_owned()),
                auth: Some(AuthDocument {
                    header: "Authorization".to_owned(),
                    scheme: "Basic".to_owned(),
                    username: "opencode".to_owned(),
                    password: "fake-engine-credential".to_owned(),
                }),
                access: Some("owner".to_owned()),
            },
        };
        let debug = format!("{grant:?}");
        assert!(!debug.contains(canary));
        assert!(!debug.contains("surf_fake_current"));
        let validated = validate_grant(grant, &target(), None).expect("the grant validates");
        assert_eq!(validated.surface_id, "surf_fake_current");
        assert_eq!(
            validated.endpoint.native_session_id.as_deref(),
            Some("ses_fake_native")
        );
    }

    #[test]
    fn error_messages_have_no_raw_stackspirit_text() {
        for error in [
            ChatWriterError::NodeHosted,
            ChatWriterError::NotHome,
            ChatWriterError::OrchestratorStopped,
            ChatWriterError::StackspiritTooOld,
            ChatWriterError::AttachConflict,
            ChatWriterError::AttachRefused,
            ChatWriterError::AttachTimeout,
            ChatWriterError::AttachFailed,
            ChatWriterError::GrantRejected,
            ChatWriterError::SessionMismatch,
            ChatWriterError::LeaseLost,
            ChatWriterError::ReadOnly,
            ChatWriterError::HarnessNotWired,
            ChatWriterError::WriterNotConfigured,
        ] {
            let rendered = format!("{} {:?}", error.spirit().message, error.spirit().hint);
            for forbidden in ["http://", "127.0.0.1", "token", "Authorization", "surface_"] {
                assert!(
                    !rendered.contains(forbidden),
                    "{error:?} leaked {forbidden}: {rendered}"
                );
            }
        }
    }

    fn node_grant(surface: &str, token: Option<&str>) -> WriterGrant {
        WriterGrant {
            surface_id: surface.to_owned(),
            token: token.map(str::to_owned),
            owner: GrantOwner {
                session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
                surface_id: Some(surface.to_owned()),
                kind: "chat".to_owned(),
                label: Some("StackSpirit · macbook".to_owned()),
                holder: Some("stackspirit".to_owned()),
                node: Some("macbook".to_owned()),
                mode: None,
                state: None,
                activity: None,
                epoch: None,
            },
            publish: None,
            endpoint: GrantEndpoint {
                name: "global".to_owned(),
                app: "opencode".to_owned(),
                session_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
                location: "node".to_owned(),
                node: Some("macbook".to_owned()),
                state: "running".to_owned(),
                url: Some("http://127.0.0.1:1".to_owned()),
                native_session_id: Some("ses_fake_native".to_owned()),
                auth: Some(AuthDocument {
                    header: "Authorization".to_owned(),
                    scheme: "Basic".to_owned(),
                    username: "opencode".to_owned(),
                    password: "fake-engine-credential".to_owned(),
                }),
                access: Some("owner".to_owned()),
            },
        }
    }

    #[test]
    fn a_node_grant_is_accepted_only_for_a_colocated_attach_with_the_requested_surface() {
        let surface = "01ARZ3NDEKTSV4RRFFQ69G5FBA";
        // Co-located: the app named the surface, no token, location node.
        let validated = validate_grant(node_grant(surface, None), &target(), Some(surface))
            .expect("a co-located node grant validates without a token");
        assert_eq!(validated.surface_id, surface);
        assert_eq!(validated.endpoint.location, "node");
        // A home attach never accepts a node grant, and never a missing token.
        assert_eq!(
            validate_grant(node_grant(surface, Some("tok")), &target(), None).err(),
            Some(ChatWriterError::NodeHosted)
        );
        // A grant for another surface than the one the app asked for is rejected.
        assert_eq!(
            validate_grant(
                node_grant("01ARZ3NDEKTSV4RRFFQ69G5FBB", None),
                &target(),
                Some(surface)
            )
            .err(),
            Some(ChatWriterError::GrantRejected)
        );
        // A home-style grant without a token is rejected.
        let mut home = node_grant(surface, None);
        home.endpoint.location = "home".to_owned();
        assert_eq!(
            validate_grant(home, &target(), None).err(),
            Some(ChatWriterError::GrantRejected)
        );
    }

    #[test]
    fn locality_is_colocated_only_for_the_connected_local_agent_node() {
        let local = ConnectedAgentNode::local("macbook");
        assert_eq!(
            classify_node_locality(Some(&local), Some("macbook")),
            NodeLocality::CoLocated
        );
        // Another node, an unknown node and no connected agent are all remote.
        assert_eq!(
            classify_node_locality(Some(&local), Some("vps-2")),
            NodeLocality::RemoteNode
        );
        assert_eq!(
            classify_node_locality(Some(&local), None),
            NodeLocality::RemoteNode
        );
        assert_eq!(
            classify_node_locality(Some(&local), Some("")),
            NodeLocality::RemoteNode
        );
        assert_eq!(
            classify_node_locality(None, Some("macbook")),
            NodeLocality::RemoteNode
        );
    }
}
