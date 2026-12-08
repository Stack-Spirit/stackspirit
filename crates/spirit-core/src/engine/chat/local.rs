//! The bundled-engine local transport: health, session, message, log, abort and pump.
//!
//! The transport never spawns an engine. It calls the injected [`ChatEngine`], which
//! the desktop wires to the existing `EngineSupervisor` singleton. The loopback port,
//! workspace and native session ids stay in this module: no serialized DTO or error
//! carries an endpoint URL, port, credential or path.
//!
//! StackSpirit's cooperative owner is reduced to display fields here. The bundled engine is the
//! app's only writer and reports `ownership: None` / `access: owner`; a local orchestrator
//! reports the document's owner and writability, defaulting to `read_only`.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use ulid::Ulid;
use zeroize::Zeroizing;

use crate::engine::chat::endpoint::{
    ChatEndpointResolver, EndpointAccessWire, LoopbackAuth, LoopbackHost, MirroredMessage,
    ResolvedEndpoint, SessionOwnerWire, StackspiritEndpointResolver,
};
use crate::engine::chat::home::{HOME_BRIDGE_TOKEN_HEADER, SharedHomeBridge, home_unreachable};
use crate::engine::chat::model::{
    ChatAccess, ChatActivity, ChatCloseReason, ChatEvent, ChatLogPage, ChatLogQuery, ChatMessage,
    ChatMessageOrigin, ChatModelTier, ChatModelView, ChatOwnershipView, ChatPermissionDecision,
    ChatPermissionPrompt, ChatRetryStatus, ChatRole, ChatSendReceipt, ChatSessionId,
    ChatSessionLocation, ChatSessionState, ChatSessionView, ChatStartInput, ChatToolActivity,
    ChatToolStatus, ChatTurnError, ChatTurnModel, ChatUsageView, ChatWriterState, ChatWriterView,
    MAX_ACTIVITY_ITEMS, MAX_MESSAGE_CHARS, cap_text, display_snippet, normalize_text,
    validate_project_name, validate_user_text,
};
use crate::engine::chat::pump::{
    ApplyOutcome, ChatEventApplier, ChatEventBus, Mapped, SseEventMapper, retry_status,
};
use crate::engine::chat::sse::{
    SseFrame, SseParser, StreamSupport, error_status, parse_engine_event, parse_session_status,
};
use crate::engine::chat::writer::{ChatWriter, ChatWriterConfig, ChatWriterError, WriterTarget};
use crate::engine::{EngineChoice, EngineStatus};
use crate::error::{SpiritError, SpiritErrorCode};
use crate::time::{Clock, SystemClock, Timestamp, saturating_age_secs};

/// The 10-minute turn cap from `docs/ORCHESTRATOR-CHAT.md` §2.2.4.
const TURN_CAP: Duration = Duration::from_secs(10 * 60);
/// Loopback TCP connect budget.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(700);
/// Health read budget.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(3);
/// Session/metadata read budget.
const SESSION_TIMEOUT: Duration = Duration::from_secs(3);
/// Abort read budget; the caller retries once.
const ABORT_TIMEOUT: Duration = Duration::from_secs(3);
/// SSE response-header budget.
const SSE_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
/// One SSE idle read slice. Sixty slices make the 60 s idle rule.
const SSE_READ_TIMEOUT: Duration = Duration::from_secs(1);
/// The SSE idle cap from §2.2.4.
const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest accepted local response body.
const MAX_HTTP_BODY: usize = 16 * 1024 * 1024;
/// SSE reconnect attempts before `stream_lost`.
const MAX_SSE_ATTEMPTS: usize = 5;
/// The bounded reconnects from §2.2.4.
const SSE_BACKOFF: [Duration; 5] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
/// Broadcast capacity for chat events.
const EVENT_CAPACITY: usize = 256;
/// SSE signal channel capacity.
const SSE_CAPACITY: usize = 64;
/// The title of the single local setup session.
const SETUP_TITLE: &str = "StackSpirit setup";

/// A core-only v1 chat endpoint.
///
/// The setup assistant uses the bundled engine's private workspace header. A
/// StackSpirit-reported `global`/`project` orchestrator supplies its own loopback credential and,
/// when StackSpirit or the app's session list reports one, its orchestrator workspace header.
/// The struct has no unredacted `Debug`; the port, workspace and credential never appear
/// in a serialized chat value.
#[derive(Clone)]
struct ChatEndpoint {
    host: LoopbackHost,
    port: u16,
    /// The workspace header, when one is known.
    directory: Option<PathBuf>,
    /// True only for the one bundled setup engine; the event pump uses it to avoid
    /// treating an orchestrator as the setup server.
    setup: bool,
    /// The loopback credential; `None` for the unauthenticated bundled engine.
    auth: Option<Arc<LoopbackAuth>>,
    /// True when an OpenCode 2.x host serves its JSON/SSE API under `/api`.
    api_prefix: bool,
    /// The Home loopback-bridge token, sent only on a bridged Home endpoint.
    bridge_token: Option<Arc<Zeroizing<String>>>,
}

impl ChatEndpoint {
    fn engine(port: u16, workspace: &Path) -> Self {
        Self {
            host: LoopbackHost::V4,
            port,
            directory: Some(workspace.to_path_buf()),
            setup: true,
            auth: None,
            api_prefix: false,
            bridge_token: None,
        }
    }

    /// A bundled-engine endpoint rooted in a session's own workspace directory.
    fn engine_in(port: u16, directory: PathBuf) -> Self {
        Self {
            directory: Some(directory),
            ..Self::engine(port, Path::new(""))
        }
    }

    fn orchestrator(endpoint: ResolvedEndpoint) -> Self {
        Self {
            host: endpoint.host,
            port: endpoint.port,
            directory: endpoint.workspace,
            setup: false,
            auth: endpoint.auth.map(Arc::new),
            api_prefix: false,
            bridge_token: None,
        }
    }

    fn socket_address(&self) -> SocketAddr {
        self.host.socket_address(self.port)
    }
}

impl fmt::Debug for ChatEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatEndpoint")
            .field("host", &"[redacted]")
            .field("port", &"[redacted]")
            .field("directory", &self.directory.as_ref().map(|_| "[redacted]"))
            .field("auth", &self.auth)
            .field(
                "bridge_token",
                &self.bridge_token.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// The engine boundary the chat transport needs.
///
/// The desktop implements this by delegating to the existing engine supervisor; chat
/// never calls `spawn`, `reserve_loopback_port` or `Command::new` itself.
#[async_trait]
pub trait ChatEngine: Send + Sync {
    /// Ensures the bundled engine is healthy and returns its current loopback port.
    async fn ensure_ready(&self) -> Result<u16, SpiritError>;

    /// Returns the locally selected model, if any.
    fn selected_model(&self) -> Option<ChatModelView> {
        None
    }

    /// Returns every model the running engine reports as usable now.
    ///
    /// The default only knows the selected model. A real engine adapter overrides this
    /// with verified included models plus models whose provider key is configured.
    fn available_models(&self) -> Vec<ChatModelView> {
        self.selected_model().into_iter().collect()
    }

    /// Re-reads the usable model catalog from the engine so the next
    /// [`ChatEngine::available_models`] reflects a provider that was just added, removed or
    /// connected. The default does nothing: an adapter whose `available_models` is already
    /// live needs no refresh. It must never start the engine.
    async fn refresh_models(&self) {}

    /// Selects a model for the setup assistant.
    ///
    /// `persist` is true only for an explicit owner choice. The automatic default passes
    /// false so a launch never looks like the owner saved a model in Settings.
    async fn select_model(
        &self,
        _model_id: &str,
        _persist: bool,
    ) -> Result<ChatModelView, SpiritError> {
        Err(model_selection_unavailable_error())
    }

    /// Returns the engine status for the external-engine gate.
    ///
    /// This is core-only and is never serialized into a chat DTO.
    fn status(&self) -> EngineStatus {
        EngineStatus::default()
    }
}

/// The chat transport boundary. The desktop command layer and the future server
/// transport share this trait.
#[async_trait]
pub trait ChatTransport: Send + Sync {
    /// Ensures the engine and creates/attaches the native session.
    async fn start(&self, input: ChatStartInput) -> Result<ChatSessionView, SpiritError>;
    /// Reuses the stored native session; never creates one.
    async fn attach(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError>;
    /// Accepts one user turn and returns immediately.
    async fn send(
        &self,
        session: &ChatSessionId,
        text: &str,
    ) -> Result<ChatSendReceipt, SpiritError>;
    /// Accepts one user turn with an optional reasoning variant and attachments.
    async fn send_turn(
        &self,
        session: &ChatSessionId,
        text: &str,
        variant: Option<&str>,
        attachments: &[super::ChatAttachment],
    ) -> Result<ChatSendReceipt, SpiritError>;
    /// Aborts the turn when supported and returns the stopped view.
    async fn stop(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError>;
    /// One-click Start for a project orchestrator: attaches StackSpirit's local endpoint or falls
    /// back to a project session on the bundled engine. Never a `chat_not_configured`
    /// dead end.
    async fn provision_orchestrator(&self, project: &str) -> Result<ChatSessionView, SpiritError>;
    /// Switches the setup assistant's model and returns the updated view.
    async fn set_model(
        &self,
        session: &ChatSessionId,
        model_id: &str,
    ) -> Result<ChatSessionView, SpiritError>;
    /// Reads one backward log page.
    async fn log(
        &self,
        session: &ChatSessionId,
        query: &ChatLogQuery,
    ) -> Result<ChatLogPage, SpiritError>;

    /// Compacts the session's LLM context and returns the refreshed view.
    async fn compact(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError>;
}

/// A core-only native session summary. It is never a serialized chat DTO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSession {
    /// Native session id, core-only.
    pub id: String,
    /// Native title, when reported.
    pub title: String,
}

/// Creates the real StackSpirit universal orchestrator session for a project on the connected VPS
/// (`stackspirit orchestrator new --name <project> --project <project> --app opencode --node
/// <local>` plus local pairing). The desktop injects a StackSpirit-backed implementation; core-only.
#[async_trait]
pub trait ChatOrchestratorProvisioner: Send + Sync {
    /// Ensures the orchestrator exists and is running. An error whose message starts with
    /// `chat_not_configured` means no VPS host or enrolled local node is connected, so the
    /// caller falls back to the local engine; any other error is returned to the owner.
    async fn ensure_orchestrator(
        &self,
        project: &str,
    ) -> Result<Option<KnownOrchestratorSession>, SpiritError>;
}

/// The real StackSpirit universal session a project orchestrator is bound to, as ensured on the
/// VPS and paired on this Mac. Core-only: none of these values is serialized into a chat DTO.
#[derive(Clone, PartialEq, Eq)]
pub struct KnownOrchestratorSession {
    /// The StackSpirit universal session id.
    pub session_id: String,
    /// The dedicated StackSpirit Desktop surface (`chat` kind, app `stackspirit`) bound to that
    /// session on this Mac, when known. Never a standalone `opencode` surface: the embedded MCP
    /// acts as this surface, so reusing another would take its writer lease over.
    pub surface_id: Option<String>,
    /// The Mac agent socket `stackspirit mcp --agent-socket` connects to, when known.
    pub agent_socket_path: Option<PathBuf>,
}

impl KnownOrchestratorSession {
    /// A session with no surface wiring yet.
    #[must_use]
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            surface_id: None,
            agent_socket_path: None,
        }
    }

    /// The valid `stackspirit mcp` argv, or `None` unless both the surface and the agent socket are
    /// known. The installed CLI requires `--surface` and has no `--agent` flag, so nothing
    /// unstartable is ever produced.
    #[must_use]
    pub fn mcp_command(&self) -> Option<Vec<String>> {
        let surface = self.surface_id.as_deref()?;
        let socket = self.agent_socket_path.as_deref()?;
        crate::wire::ensure_surface_id(surface).ok()?;
        if !socket.is_absolute() || socket.to_string_lossy().contains('\0') {
            return None;
        }
        Some(crate::stackspirit::local::stackspirit_mcp_argv(
            socket, surface,
        ))
    }
}

impl fmt::Debug for KnownOrchestratorSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KnownOrchestratorSession")
            .field("session_id", &"[redacted]")
            .field("surface_id", &self.surface_id)
            .field(
                "agent_socket_path",
                &self.agent_socket_path.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// The local chat provider for the bundled StackSpirit Engine.
pub struct LocalChatProvider {
    inner: Arc<Inner>,
}

/// Best-effort DB-aligned context telemetry for Universal Sessions. Implementations must
/// never block on or take a surface lease.
#[async_trait::async_trait]
pub trait SessionTelemetrySink: Send + Sync {
    /// Pushes the latest context reading for one StackSpirit session; failures are ignored.
    async fn push(
        &self,
        session_id: &str,
        telemetry: &crate::stackspirit::client::SessionTelemetry,
    );
    /// Reads the stored reading for one StackSpirit session, when there is one.
    async fn read(&self, session_id: &str) -> Option<crate::stackspirit::client::SessionTelemetry>;
}

/// The DB telemetry record for a usage reading.
fn telemetry_from_usage(usage: &ChatUsageView) -> crate::stackspirit::client::SessionTelemetry {
    crate::stackspirit::client::SessionTelemetry {
        context_used: usage.context_tokens_used,
        context_limit: usage.context_limit,
        usage_percent: usage.context_percent,
        cache_hit_percent: usage.cache_hit_percent,
        cost_usd: usage.cost_usd,
        surface_id: None,
        updated_at: None,
    }
}

/// Rough token estimate (about four characters per token) of the compacted summary, which is
/// the last assistant message in the reloaded log.
fn estimate_summary_tokens(messages: &[ChatMessage]) -> u64 {
    let chars: usize = messages
        .iter()
        .rev()
        .find(|message| message.role == ChatRole::Assistant)
        .map(|message| message.text.iter().map(|text| text.chars().count()).sum())
        .unwrap_or(0);
    (chars as u64).div_ceil(4)
}

/// Seeds a usage reading from the DB record when the live log has no context reading.
fn seed_usage_from_telemetry(
    usage: Option<ChatUsageView>,
    telemetry: &crate::stackspirit::client::SessionTelemetry,
) -> Option<ChatUsageView> {
    let used = telemetry.context_used?;
    let mut usage = usage.unwrap_or_default();
    if usage.context_tokens_used.is_some() {
        return Some(usage);
    }
    usage.context_tokens_used = Some(used);
    if usage.context_limit.is_none() {
        usage.context_limit = telemetry.context_limit.filter(|limit| *limit > 0);
    }
    if usage.cache_hit_percent.is_none() {
        usage.cache_hit_percent = telemetry.cache_hit_percent;
    }
    if usage.cost_usd.is_none() {
        usage.cost_usd = telemetry.cost_usd;
    }
    usage.context_percent = None;
    usage.context_remaining = None;
    Some(usage.with_context_limit(None))
}

struct Inner {
    telemetry: Option<Arc<dyn SessionTelemetrySink>>,
    engine: Arc<dyn ChatEngine>,
    workspace: PathBuf,
    resolver: Arc<dyn ChatEndpointResolver>,
    /// Loopback bridge to Home; `None` means Home endpoints are reached directly.
    home_bridge: Option<SharedHomeBridge>,
    provisioner: Option<Arc<dyn ChatOrchestratorProvisioner>>,
    writer_config: Option<ChatWriterConfig>,
    stream_support: StreamSupport,
    /// When the last live SSE frame arrived, for the active-turn fallback watcher.
    sse_frame_at: std::sync::Mutex<Option<Instant>>,
    /// Set once an endpoint answered 200 but not as an event stream.
    sse_unsupported: AtomicBool,
    bus: ChatEventBus,
    state: Mutex<ProviderState>,
    pumps: std::sync::Mutex<HashMap<u16, PumpSlot>>,
    /// The catalog last published to the views, and when the engine was last asked.
    catalog: std::sync::Mutex<CatalogState>,
    clock: Arc<dyn Clock>,
}

/// How long a catalog read stays fresh before an open/attach/take-over re-reads it.
const CATALOG_TTL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct CatalogState {
    refreshed_at: Option<Instant>,
    published: Option<Vec<ChatModelView>>,
}

#[derive(Default)]
struct ProviderState {
    sessions: HashMap<ChatSessionId, SessionRecord>,
}

struct SessionRecord {
    native_session_id: String,
    /// The endpoint this session is attached to. Core-only.
    endpoint: Option<ChatEndpoint>,
    /// The StackSpirit home session reported with the endpoint. Core-only.
    stackspirit_session_id: Option<String>,
    /// True when a project session runs on the bundled engine because StackSpirit has no local
    /// endpoint for it yet (the one-click Start fallback). It behaves like the setup session.
    engine_backed: bool,
    /// The StackSpirit universal session wired into a bundled-engine project session. Core-only.
    known: Option<KnownOrchestratorSession>,
    /// True once the `stackspirit` MCP server was registered with the bundled engine for it.
    stackspirit_mcp_wired: bool,
    state: ChatSessionState,
    attached: bool,
    started_at: Option<Timestamp>,
    last_event_at: Option<Timestamp>,
    error: Option<SpiritError>,
    usage: Option<ChatUsageView>,
    applier: ChatEventApplier,
    mapper: SseEventMapper,
    active_turn: Option<String>,
    turn_completed: bool,
    /// Permission requests OpenCode is waiting on, oldest first.
    pending_permissions: Vec<ChatPermissionPrompt>,
    /// An active `session.status` retry, when OpenCode is sleeping before another try.
    retry: Option<ChatRetryStatus>,
    /// Display-only cooperative owner from the last resolved endpoint, when reported.
    ownership: Option<ChatOwnershipView>,
    /// Whether this caller may write to the local endpoint.
    access: ChatAccess,
    /// The app the orchestrator runs (`opencode`), from the endpoint document. Safe metadata.
    app: Option<String>,
    /// The activity last pushed to the writer, so only a change is forwarded.
    last_activity: ChatActivity,
    /// The writer manager for a StackSpirit orchestrator, when the provider installs one.
    ///
    /// The manager owns at most one attach child. Dropping the record drops the manager,
    /// whose `Drop` releases the child.
    writer: Option<Arc<ChatWriter>>,
    /// The model the orchestrator's own session reports (newest `model-switched` item or
    /// assistant `model`). `None` until one is read; never the app's catalog default.
    observed_model: Option<ChatTurnModel>,
    /// True while a coalesced tool-activity log refresh is queued.
    tool_refresh_queued: bool,
    /// Identifies the in-flight background turn so a late response after Stop is ignored.
    turn_seq: u64,
    /// True between a Stop and the next send; late frames from the aborted turn are dropped.
    turn_cancelled: bool,
    /// Cross-surface turns the live native log did not hold when this surface took over.
    /// Sent once as system context with the next turn, then cleared.
    unseen_context: Option<Vec<ChatMessage>>,
    /// The `session_compact` tool-call id the live context was last compacted for, so one
    /// compaction event triggers the native compact exactly once.
    last_auto_compact: Option<String>,
}

impl SessionRecord {
    fn new(native_session_id: String) -> Self {
        Self {
            native_session_id,
            endpoint: None,
            stackspirit_session_id: None,
            engine_backed: false,
            known: None,
            stackspirit_mcp_wired: false,
            state: ChatSessionState::Idle,
            attached: false,
            started_at: None,
            last_event_at: None,
            error: None,
            usage: None,
            applier: ChatEventApplier::new(),
            mapper: SseEventMapper::new(),
            active_turn: None,
            turn_completed: false,
            pending_permissions: Vec::new(),
            retry: None,
            ownership: None,
            access: ChatAccess::ReadOnly,
            app: None,
            last_activity: ChatActivity::Idle,
            writer: None,
            unseen_context: None,
            last_auto_compact: None,
            observed_model: None,
            tool_refresh_queued: false,
            turn_seq: 0,
            turn_cancelled: false,
        }
    }
}

#[derive(Default)]
struct PumpSlot {
    /// True for the one bundled-engine endpoint. A restarted setup engine replaces its
    /// old pump instead of leaving two setup streams alive.
    setup: bool,
    cancel: Option<Arc<AtomicBool>>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let mut pumps = self
            .pumps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, mut slot) in pumps.drain() {
            if let Some(cancel) = slot.cancel.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            if let Some(handle) = slot.handle.take() {
                handle.abort();
            }
        }
    }
}

impl LocalChatProvider {
    /// Builds a local provider around an injected engine and private setup workspace.
    #[must_use]
    pub fn new(engine: Arc<dyn ChatEngine>, workspace: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                telemetry: None,
                engine,
                workspace,
                resolver: Arc::new(StackspiritEndpointResolver::new()),
                home_bridge: None,
                provisioner: None,
                writer_config: None,
                stream_support: StreamSupport::default(),
                sse_frame_at: std::sync::Mutex::new(None),
                sse_unsupported: AtomicBool::new(false),
                bus: ChatEventBus::new(EVENT_CAPACITY),
                state: Mutex::new(ProviderState::default()),
                pumps: std::sync::Mutex::new(HashMap::new()),
                catalog: std::sync::Mutex::new(CatalogState::default()),
                clock: Arc::new(SystemClock),
            }),
        }
    }

    /// Installs the DB-aligned session telemetry sink (best effort push and seed).
    #[must_use]
    pub fn with_telemetry_sink(mut self, sink: Arc<dyn SessionTelemetrySink>) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("the telemetry sink must be configured before the provider is shared");
        inner.telemetry = Some(sink);
        self
    }

    /// Replaces the StackSpirit endpoint resolver.
    ///
    /// Production uses the installed `stackspirit` CLI; tests inject a resolver pointed at a
    /// fake `stackspirit` on `PATH`.
    #[must_use]
    pub fn with_endpoint_resolver(mut self, resolver: Arc<dyn ChatEndpointResolver>) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("the endpoint resolver must be configured before the provider is shared");
        inner.resolver = resolver;
        self
    }

    /// Routes `location: "home"` orchestrators through the unified Home loopback bridge.
    ///
    /// Without it a Home endpoint is dialed directly (Home co-located with this machine).
    /// With it, every Home request and stream goes through the bridge and an unreachable
    /// Home is a typed gate, never a fallback to the bundled engine.
    #[must_use]
    pub fn with_home_bridge(mut self, bridge: SharedHomeBridge) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("the home bridge must be configured before the provider is shared");
        inner.home_bridge = Some(bridge);
        self
    }

    /// Installs the StackSpirit orchestrator provisioner used by one-click Start.
    #[must_use]
    pub fn with_orchestrator_provisioner(
        mut self,
        provisioner: Arc<dyn ChatOrchestratorProvisioner>,
    ) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("the provisioner must be configured before the provider is shared");
        inner.provisioner = Some(provisioner);
        self
    }

    /// Installs the StackSpirit writer/lease manager for `global`/`project` chat.
    ///
    /// This is the Phase 1 core wiring point. A provider built without it keeps the
    /// legacy transport path and omits the optional `writer` view; the desktop bridge
    /// installs the manager in Phase 2. When installed, a StackSpirit orchestrator session may
    /// send only while this app holds the lease and the endpoint reports `owner`, and
    /// the session view carries the safe writer state.
    #[must_use]
    pub fn with_chat_writer(mut self, config: ChatWriterConfig) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("the chat writer must be configured before the provider is shared");
        inner.writer_config = Some(config);
        self
    }

    /// Replaces the clock. Tests use it; production uses the system clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.clock = clock;
        }
        self
    }

    /// Enables the SSE path only when probe evidence pinned the frames.
    ///
    /// The production constructor always starts [`StreamSupport::Unpinned`]; fake
    /// engine tests explicitly opt in to the contract shape.
    #[must_use]
    pub fn with_stream_support(mut self, support: StreamSupport) -> Self {
        let inner = Arc::get_mut(&mut self.inner)
            .expect("stream support must be configured before the provider is shared");
        inner.stream_support = support;
        self
    }

    /// Subscribes to the revisioned event fan-out.
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<ChatEvent> {
        self.inner.bus.subscribe()
    }

    /// Returns the honest live-text capability.
    #[must_use]
    pub fn streaming_support(&self) -> &StreamSupport {
        &self.inner.stream_support
    }

    /// Returns the exact safe reason live text is disabled, when it is.
    #[must_use]
    pub fn streaming_support_reason(&self) -> Option<&str> {
        self.inner.stream_support.reason()
    }

    /// Re-points every bundled-engine session (the setup assistant and any project
    /// orchestrator that fell back to the bundled engine) at the possibly restarted
    /// engine and broadcasts a fresh `ChatEvent::Session` carrying the current model list.
    ///
    /// A key change restarts the sidecar on a new port. Without this, mounted chat views
    /// keep the stale `available_models` and a stale-port pump would report
    /// `stream_lost`. Does nothing when no bundled-engine session has been registered.
    pub async fn refresh_setup_models(&self) {
        self.inner.clone().rebind_engine_sessions().await;
    }

    /// Lists the native engine sessions. Core-only; the renderer never receives these ids.
    pub async fn native_sessions(&self) -> Result<Vec<NativeSession>, SpiritError> {
        let endpoint = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(&ChatSessionId::Setup)
                .and_then(|record| record.endpoint.clone())
        }
        .ok_or_else(chat_not_started_error)?;
        let response = self
            .inner
            .request(
                "GET",
                endpoint,
                "/session".to_owned(),
                None,
                SESSION_TIMEOUT,
            )
            .await?;
        ensure_success(&response)?;
        Ok(parse_native_sessions(&response.body))
    }

    /// Ensures the right endpoint and attaches the native session.
    ///
    /// The setup assistant starts or reuses the bundled engine. A Local `global` or
    /// `project` session resolves StackSpirit's local orchestrator endpoint and attaches to the
    /// mirrored native session; it never creates one and never starts a second engine.
    pub async fn start(&self, input: &ChatStartInput) -> Result<ChatSessionView, SpiritError> {
        validate_start(input)?;
        match &input.session {
            ChatSessionId::Setup | ChatSessionId::Local => self.start_setup(input).await,
            ChatSessionId::Global | ChatSessionId::Project(_) => {
                self.start_orchestrator(input).await
            }
        }
    }

    async fn is_engine_backed(&self, session: &ChatSessionId) -> bool {
        let state = self.inner.state.lock().await;
        state
            .sessions
            .get(session)
            .is_some_and(|record| record.engine_backed)
    }

    /// One-click Start for a project orchestrator. It first looks for StackSpirit's local
    /// endpoint; when there is none (`chat_not_configured`) it falls back to a
    /// project-titled session on the bundled engine, which uses the owner's connected
    /// OpenCode or BYOK models, so the owner can chat immediately. Any other failure is
    /// returned unchanged. Idempotent: a running fallback session is reused.
    pub async fn provision_orchestrator(
        &self,
        project: &str,
    ) -> Result<ChatSessionView, SpiritError> {
        validate_project_name(project)?;
        let mut known = None;
        if let Some(provisioner) = &self.inner.provisioner {
            match provisioner.ensure_orchestrator(project).await {
                Ok(ensured) => known = ensured,
                Err(error) if error.message.starts_with("chat_not_configured") => {}
                Err(error) => return Err(error),
            }
        }
        self.provision_orchestrator_with(project, known).await
    }

    /// One-click Start with the StackSpirit universal session the caller already ensured.
    ///
    /// It never short-circuits a session that fell back to the bundled engine: every Start
    /// first looks for StackSpirit's local endpoint again, so a session stuck in the fallback is
    /// upgraded to the real orchestrator as soon as one exists. Without an endpoint, the
    /// bundled-engine session is kept (idempotently) and its StackSpirit context, `AGENTS.md` and
    /// `stackspirit` MCP registration are refreshed from `known`.
    pub async fn provision_orchestrator_with(
        &self,
        project: &str,
        known: Option<KnownOrchestratorSession>,
    ) -> Result<ChatSessionView, SpiritError> {
        validate_project_name(project)?;
        let session = ChatSessionId::Project(project.to_owned());
        let existing = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(&session)
                .filter(|record| !record.engine_backed)
                .and_then(|record| record.stackspirit_session_id.clone())
        }
        .or_else(|| known.as_ref().map(|known| known.session_id.clone()));
        match self
            .inner
            .resolve_local_endpoint(project, existing.as_deref())
            .await
        {
            Ok(resolved) => self.open_orchestrator(project, &session, resolved).await,
            Err(error) if error.message.starts_with("chat_not_configured") => {
                if self.is_engine_backed(&session).await {
                    self.refresh_engine_context(&session, project, known)
                        .await?;
                    self.attach_setup(&session).await
                } else {
                    self.start_engine_backed(&session, project, known).await
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Re-writes the StackSpirit context of an existing bundled-engine project session.
    async fn refresh_engine_context(
        &self,
        session: &ChatSessionId,
        project: &str,
        known: Option<KnownOrchestratorSession>,
    ) -> Result<(), SpiritError> {
        let port = self.inner.ensure_engine().await?;
        self.inner.check_health(port).await?;
        let directory = self.inner.engine_directory(session);
        prepare_orchestrator_workspace(&directory, session, project, known.as_ref())?;
        let wired = match &known {
            Some(known) => {
                let endpoint = self.inner.engine_endpoint(session, port);
                self.inner.register_stackspirit_mcp(&endpoint, known).await
            }
            None => false,
        };
        let mut state = self.inner.state.lock().await;
        if let Some(record) = state.sessions.get_mut(session) {
            record.known = known;
            record.stackspirit_mcp_wired = wired;
        }
        Ok(())
    }

    async fn start_engine_backed(
        &self,
        session: &ChatSessionId,
        project: &str,
        known: Option<KnownOrchestratorSession>,
    ) -> Result<ChatSessionView, SpiritError> {
        let port = self.inner.ensure_engine().await?;
        self.inner.check_health(port).await?;
        let directory = self.inner.engine_directory(session);
        prepare_orchestrator_workspace(&directory, session, project, known.as_ref())?;
        let mut endpoint = self.inner.engine_endpoint(session, port);
        // OpenCode 2.x: create the session and register the MCP under `/api`.
        endpoint.api_prefix = self.inner.detect_api_prefix(&endpoint).await;
        // `POST /mcp` is only ever sent for a project session, never for Setup, and only
        // when the surface and agent socket make the `stackspirit mcp` command startable.
        let wired = match &known {
            Some(known) => self.inner.register_stackspirit_mcp(&endpoint, known).await,
            None => false,
        };
        let _ = self.inner.resolve_setup_model().await;
        let native = self
            .inner
            .create_orchestrator_session(&endpoint, &format!("{project} orchestrator"))
            .await?;
        let body = self.inner.read_log(&endpoint, &native).await?;
        let usage = self.inner.usage_from_log(&body, true);
        let now = self.inner.clock.now();
        let view = {
            let mut state = self.inner.state.lock().await;
            let mut record = SessionRecord::new(native);
            record.endpoint = Some(endpoint.clone());
            record.engine_backed = true;
            record.stackspirit_session_id = known.as_ref().map(|known| known.session_id.clone());
            record.known = known;
            record.stackspirit_mcp_wired = wired;
            record.state = ChatSessionState::Ready;
            record.attached = true;
            record.started_at = Some(now);
            record.last_event_at = Some(now);
            record.usage = usage;
            record
                .applier
                .replace_log(parse_log(&body, self.inner.clock.now()));
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            let view = self.inner.view_for(session, &record);
            state.sessions.insert(session.clone(), record);
            view
        };
        let view = self.inner.clone().emit_session(view).await;
        ensure_pump(&self.inner, &endpoint);
        Ok(self.inner.current_view(session).await.unwrap_or(view))
    }

    async fn start_setup(&self, input: &ChatStartInput) -> Result<ChatSessionView, SpiritError> {
        let port = self.inner.ensure_engine().await?;
        self.inner.check_health(port).await?;
        let mut endpoint = if matches!(input.session, ChatSessionId::Local) {
            // The app-owned Local chat gets its own empty workspace; it never shares
            // the setup directory.
            let directory = self.inner.engine_directory(&input.session);
            std::fs::create_dir_all(&directory).map_err(|_| {
                engine_not_ready_error("the local chat workspace could not be created")
            })?;
            ChatEndpoint::engine_in(port, directory)
        } else {
            ChatEndpoint::engine(port, &self.inner.workspace)
        };
        endpoint.api_prefix = self.inner.detect_api_prefix(&endpoint).await;
        // An unsaved first run defaults to the first verified free runtime model. A
        // selection failure is not fatal: the view honestly reports no model.
        let _ = self.inner.resolve_setup_model().await;

        let existing = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(&input.session)
                .map(|record| record.native_session_id.clone())
        };
        let native = if input.resumes() {
            if let Some(native) = existing {
                match self.inner.get_native_session(&endpoint, &native).await {
                    Ok(()) => native,
                    Err(error) if error.code == SpiritErrorCode::NotFound => {
                        self.inner.remove_session(&input.session).await;
                        return Err(session_lost_error());
                    }
                    Err(error) => return Err(error),
                }
            } else {
                self.inner.create_native_session(&endpoint).await?
            }
        } else {
            self.inner.create_native_session(&endpoint).await?
        };
        let body = self.inner.read_log(&endpoint, &native).await?;
        let usage = self.inner.usage_from_log(&body, true);
        let now = self.inner.clock.now();
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .entry(input.session.clone())
                .or_insert_with(|| SessionRecord::new(native.clone()));
            let preserve_turn =
                record.native_session_id == native && record.state == ChatSessionState::Streaming;
            record.native_session_id = native;
            record.endpoint = Some(endpoint.clone());
            record.stackspirit_session_id = None;
            if !preserve_turn {
                record.state = ChatSessionState::Ready;
                record.active_turn = None;
                record.turn_completed = false;
                record.retry = None;
                record.turn_cancelled = false;
                record.turn_seq = record.turn_seq.saturating_add(1);
            }
            record.attached = true;
            record.started_at.get_or_insert(now);
            record.last_event_at = Some(now);
            record.error = None;
            record.usage = usage;
            record
                .applier
                .replace_log(parse_log(&body, self.inner.clock.now()));
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            self.inner.view_for(&input.session, record)
        };
        let view = self.inner.clone().emit_session(view).await;
        ensure_pump(&self.inner, &endpoint);
        // A retry or permission that started before the UI attached must be visible now.
        self.inner.clone().sync_permissions(&input.session).await;
        self.inner.clone().sync_status(&input.session).await;
        Ok(self
            .inner
            .current_view(&input.session)
            .await
            .unwrap_or(view))
    }

    async fn start_orchestrator(
        &self,
        input: &ChatStartInput,
    ) -> Result<ChatSessionView, SpiritError> {
        if self.is_engine_backed(&input.session).await {
            return self.attach_setup(&input.session).await;
        }
        if !input.resumes() {
            return Err(chat_gated_error(
                "a new global/project conversation must be created in StackSpirit; StackSpirit only attaches to the mirrored session",
            ));
        }
        let name = orchestrator_name(&input.session).ok_or_else(|| {
            SpiritError::invalid_input(
                "session",
                "the setup session does not use a StackSpirit endpoint",
            )
        })?;
        let existing = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(&input.session)
                .and_then(|record| record.stackspirit_session_id.clone())
        };
        let resolved = self
            .inner
            .resolve_local_endpoint(name, existing.as_deref())
            .await?;
        self.open_orchestrator(name, &input.session, resolved).await
    }

    /// Opens the orchestrator session. A native session id that the live app no longer
    /// knows (the app server restarted or recreated its session) is re-probed once and the
    /// reported live session is adopted; only a stopped orchestrator with no live native
    /// session is `session_lost` (ss-248).
    async fn open_orchestrator(
        &self,
        name: &str,
        session: &ChatSessionId,
        resolved: ResolvedEndpoint,
    ) -> Result<ChatSessionView, SpiritError> {
        self.inner.clone().refresh_catalog(false).await;
        match self.open_orchestrator_once(name, session, resolved).await {
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                let expected = {
                    let state = self.inner.state.lock().await;
                    state
                        .sessions
                        .get(session)
                        .and_then(|record| record.stackspirit_session_id.clone())
                };
                let reprobed = self
                    .inner
                    .resolve_local_endpoint(name, expected.as_deref())
                    .await
                    .map_err(|_| session_lost_error())?;
                self.open_orchestrator_once(name, session, reprobed).await
            }
            other => other,
        }
    }

    async fn open_orchestrator_once(
        &self,
        name: &str,
        session: &ChatSessionId,
        resolved: ResolvedEndpoint,
    ) -> Result<ChatSessionView, SpiritError> {
        let stackspirit_session_id = resolved.session_id.clone();
        let node = resolved.node.clone();
        let ownership = resolved.owner.as_ref().map(|owner| {
            let mut view = chat_ownership_view(owner);
            if let Some(config) = &self.inner.writer_config {
                config
                    .surface()
                    .mark_other_window(owner.surface_id.as_deref(), &mut view);
            }
            view
        });
        let access = ChatAccess::from(resolved.access);
        let app = resolved.app.trim().to_owned();
        let reported_native = resolved.native_session_id.clone();
        let mut endpoint = self.inner.orchestrator_endpoint(resolved)?;
        endpoint.api_prefix = self.inner.detect_api_prefix(&endpoint).await;
        // A restarted host keeps its OpenCode history but may not have re-reported the id;
        // the live loopback server is then the source of the most recent session. When a
        // brand-new orchestrator has no OpenCode sessions yet, create the first one here so
        // Desktop can chat right away without needing an external OpenCode client first.
        let mut native = match reported_native {
            Some(native) => native,
            None => match self.inner.discover_latest_native_session(&endpoint).await {
                Some(native) => native,
                None => {
                    self.inner
                        .create_orchestrator_session(&endpoint, &format!("{name} orchestrator"))
                        .await?
                }
            },
        };
        match self.inner.get_native_session(&endpoint, &native).await {
            Ok(()) => {}
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                // The host may still report a vanished id; adopt the live latest.
                let latest = self
                    .inner
                    .discover_latest_native_session(&endpoint)
                    .await
                    .filter(|latest| *latest != native);
                let Some(latest) = latest else {
                    return Err(session_lost_error());
                };
                self.inner.get_native_session(&endpoint, &latest).await?;
                native = latest;
            }
            Err(error) => return Err(error),
        }
        let body = self.inner.read_log(&endpoint, &native).await?;
        let history = self
            .inner
            .history_messages(&body, Some(&stackspirit_session_id))
            .await;
        // The orchestrator owns its model choice; only its reported token metadata is
        // used, and the context limit stays `null` because the app does not know it.
        let usage = self.inner.usage_from_log(&body, false);
        let observed_model = session_model_from_log(&body);
        let now = self.inner.clock.now();
        let writer_config = self.inner.writer_config.clone();
        let (view, writer) = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .entry(session.clone())
                .or_insert_with(|| SessionRecord::new(native.clone()));
            let preserve_turn =
                record.native_session_id == native && record.state == ChatSessionState::Streaming;
            // A held writer is the authority for access and the transport endpoint: an
            // endpoint re-read without `--surface` reports `read_only` even while this
            // app owns the lease.
            let held = record
                .writer
                .as_ref()
                .is_some_and(|writer| writer.view().state == ChatWriterState::Held);
            record.native_session_id = native.clone();
            record.endpoint = Some(endpoint.clone());
            record.stackspirit_session_id = Some(stackspirit_session_id.clone());
            // A session that was stuck on the bundled-engine fallback is now the real
            // orchestrator; it must stop behaving like the setup chat.
            record.engine_backed = false;
            record.known = None;
            record.stackspirit_mcp_wired = false;
            record.ownership = if held {
                record.writer.as_ref().and_then(|writer| writer.ownership())
            } else {
                ownership
            };
            record.access = if held { ChatAccess::Owner } else { access };
            record.app = (!app.is_empty()).then(|| app.clone());
            if held
                && let Some(active) = record
                    .writer
                    .as_ref()
                    .and_then(|writer| writer.endpoint_snapshot())
            {
                let mut effective = self.inner.orchestrator_endpoint(active)?;
                effective.api_prefix = endpoint.api_prefix;
                record.endpoint = Some(effective);
            }
            if let Some(config) = &writer_config {
                let target = WriterTarget::new(
                    name,
                    session.clone(),
                    stackspirit_session_id,
                    native.clone(),
                )
                .with_node(node);
                let writer = match record.writer.as_ref() {
                    Some(existing) if existing.matches_target(&target) => Arc::clone(existing),
                    Some(existing) if existing.same_home_session(&target) => {
                        // The app recreated its native session; the lease is for the
                        // home session and must survive the adoption.
                        existing.adopt_native(&native);
                        Arc::clone(existing)
                    }
                    _ => {
                        let writer = Arc::new(ChatWriter::new(target, config.clone()));
                        // A watcher loss must flip this session view and fence a running
                        // turn without waiting for a renderer request.
                        install_writer_listener(&writer, Arc::downgrade(&self.inner), session);
                        writer.start_watcher();
                        writer
                    }
                };
                record.writer = Some(writer);
            }
            if !preserve_turn {
                record.state = ChatSessionState::Ready;
                record.active_turn = None;
                record.turn_completed = false;
                record.retry = None;
                record.turn_cancelled = false;
                record.turn_seq = record.turn_seq.saturating_add(1);
            }
            record.attached = true;
            record.started_at.get_or_insert(now);
            record.last_event_at = Some(now);
            record.error = None;
            record.usage = usage;
            if observed_model.is_some() {
                record.observed_model = observed_model;
            }
            record.applier.replace_log(history);
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            (self.inner.view_for(session, record), record.writer.clone())
        };
        // A view open probes takeover eligibility (and reclaims our own live lease on app
        // reopen). Wait to emit the session view until probe() settles so the UI never
        // flashes a stale read-only state against our own lease.
        let view = if let Some(writer) = &writer {
            let probed = writer.probe().await;
            let mut state = self.inner.state.lock().await;
            if let Some(record) = state.sessions.get_mut(session) {
                if let Some(owner) = writer.ownership() {
                    record.ownership = Some(owner);
                }
                if probed.state == ChatWriterState::Held {
                    record.access = ChatAccess::Owner;
                    if let Some(resolved) = writer.endpoint_snapshot() {
                        let mut active = self.inner.orchestrator_endpoint(resolved)?;
                        active.api_prefix = endpoint.api_prefix;
                        record.endpoint = Some(active);
                    }
                }
            }
            drop(state);
            let refreshed = self.inner.current_view(session).await.unwrap_or(view);
            self.inner.clone().emit_session(refreshed).await
        } else {
            self.inner.clone().emit_session(view).await
        };
        let effective = writer
            .as_ref()
            .and_then(|writer| writer.endpoint_snapshot())
            .map(|resolved| {
                let mut effective = self.inner.orchestrator_endpoint(resolved)?;
                effective.api_prefix = endpoint.api_prefix;
                Ok::<_, SpiritError>(effective)
            })
            .transpose()?
            .unwrap_or_else(|| endpoint.clone());
        if writer.is_some() {
            // A held grant that just re-resolved a restarted engine keeps the lease but
            // the re-read log and transport must use the new loopback URL/auth.
            let mut state = self.inner.state.lock().await;
            if let Some(record) = state.sessions.get_mut(session) {
                record.endpoint = Some(effective.clone());
            }
        }
        ensure_pump(&self.inner, &effective);
        // A turn that was already waiting on a permission or retry when the UI (re)attached.
        self.inner.clone().sync_permissions(session).await;
        self.inner.clone().sync_status(session).await;
        Ok(self.inner.current_view(session).await.unwrap_or(view))
    }

    /// Reuses the stored native session. It never creates one.
    pub async fn attach(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        validate_attach(session)?;
        self.inner.clone().refresh_catalog(false).await;
        match session {
            ChatSessionId::Setup | ChatSessionId::Local => self.attach_setup(session).await,
            ChatSessionId::Global | ChatSessionId::Project(_) => {
                self.attach_orchestrator(session).await
            }
        }
    }

    async fn attach_setup(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        let native = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(session)
                .map(|record| record.native_session_id.clone())
        }
        .ok_or_else(chat_not_started_error)?;
        let port = self.inner.ensure_engine().await?;
        self.inner.check_health(port).await?;
        let endpoint = self.inner.engine_endpoint(session, port);
        let _ = self.inner.resolve_setup_model().await;
        match self.inner.get_native_session(&endpoint, &native).await {
            Ok(()) => {}
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                self.inner.remove_session(session).await;
                return Err(session_lost_error());
            }
            Err(error) => return Err(error),
        }
        let body = self.inner.read_log(&endpoint, &native).await?;
        let usage = self.inner.usage_from_log(&body, true);
        let now = self.inner.clock.now();
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            if record.native_session_id != native {
                return Err(session_lost_error());
            }
            let preserve_turn = record.state == ChatSessionState::Streaming;
            if !preserve_turn {
                record.state = ChatSessionState::Ready;
                record.active_turn = None;
                record.turn_completed = false;
                record.retry = None;
                record.turn_cancelled = false;
                record.turn_seq = record.turn_seq.saturating_add(1);
            }
            record.endpoint = Some(endpoint.clone());
            record.attached = true;
            record.started_at.get_or_insert(now);
            record.last_event_at = Some(now);
            record.error = None;
            record.usage = usage;
            record
                .applier
                .replace_log(parse_log(&body, self.inner.clock.now()));
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            self.inner.view_for(session, record)
        };
        let view = self.inner.clone().emit_session(view).await;
        ensure_pump(&self.inner, &endpoint);
        // A turn that was already waiting on a permission or retry when the UI (re)attached.
        self.inner.clone().sync_permissions(session).await;
        self.inner.clone().sync_status(session).await;
        Ok(self.inner.current_view(session).await.unwrap_or(view))
    }

    async fn attach_orchestrator(
        &self,
        session: &ChatSessionId,
    ) -> Result<ChatSessionView, SpiritError> {
        if self.is_engine_backed(session).await {
            return self.attach_setup(session).await;
        }
        let name = orchestrator_name(session).ok_or_else(chat_not_started_error)?;
        let existing = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(session)
                .and_then(|record| record.stackspirit_session_id.clone())
        };
        let resolved = self
            .inner
            .resolve_local_endpoint(name, existing.as_deref())
            .await?;
        let result = self.open_orchestrator(name, session, resolved).await;
        if let Err(error) = &result
            && error.code == SpiritErrorCode::NotFound
        {
            self.inner.remove_session(session).await;
        }
        result
    }

    /// Re-probes a live orchestrator whose cached native session is gone and adopts the
    /// session it reports now. A stopped orchestrator, or one with no live native session,
    /// is `session_lost` and its record is dropped.
    async fn adopt_live_native(
        &self,
        session: &ChatSessionId,
    ) -> Result<(ChatEndpoint, String), SpiritError> {
        let Some(name) = orchestrator_name(session) else {
            self.inner.remove_session(session).await;
            return Err(session_lost_error());
        };
        let expected = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(session)
                .and_then(|record| record.stackspirit_session_id.clone())
        };
        let lost = || session_lost_error();
        let resolved = match self
            .inner
            .resolve_local_endpoint(name, expected.as_deref())
            .await
        {
            Ok(resolved) => resolved,
            Err(_) => {
                self.inner.remove_session(session).await;
                return Err(lost());
            }
        };
        let stackspirit_session_id = resolved.session_id.clone();
        let reported = resolved.native_session_id.clone();
        let mut endpoint = self.inner.orchestrator_endpoint(resolved)?;
        endpoint.api_prefix = self.inner.detect_api_prefix(&endpoint).await;
        // The host may still report the id that just vanished; the live server's most
        // recent session is then the adoption candidate.
        let mut adopted = None;
        if let Some(native) = reported
            && self
                .inner
                .get_native_session(&endpoint, &native)
                .await
                .is_ok()
        {
            adopted = Some(native);
        }
        if adopted.is_none()
            && let Some(native) = self.inner.discover_latest_native_session(&endpoint).await
            && self
                .inner
                .get_native_session(&endpoint, &native)
                .await
                .is_ok()
        {
            adopted = Some(native);
        }
        let Some(native) = adopted else {
            self.inner.remove_session(session).await;
            return Err(lost());
        };
        let body = self.inner.read_log(&endpoint, &native).await?;
        let history = self
            .inner
            .history_messages(&body, Some(&stackspirit_session_id))
            .await;
        let usage = self.inner.usage_from_log(&body, false);
        let mut state = self.inner.state.lock().await;
        if let Some(record) = state.sessions.get_mut(session) {
            record.native_session_id = native.clone();
            if let Some(writer) = &record.writer {
                writer.adopt_native(&native);
            }
            // A held lease keeps its own transport endpoint; otherwise use the new one.
            let held_endpoint = record
                .writer
                .as_ref()
                .filter(|writer| writer.view().state == ChatWriterState::Held)
                .and_then(|writer| writer.endpoint_snapshot());
            let effective = match held_endpoint {
                Some(active) => {
                    let mut effective = self.inner.orchestrator_endpoint(active)?;
                    effective.api_prefix = endpoint.api_prefix;
                    effective
                }
                None => endpoint.clone(),
            };
            record.endpoint = Some(effective.clone());
            record.usage = usage;
            record.applier.replace_log(history);
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            drop(state);
            return Ok((effective, native));
        }
        drop(state);
        Ok((endpoint, native))
    }

    /// Accepts one user turn and returns immediately. Assistant text arrives as events.
    pub async fn send(
        &self,
        session: &ChatSessionId,
        text: &str,
    ) -> Result<ChatSendReceipt, SpiritError> {
        self.send_turn(session, text, None, &[]).await
    }

    /// Like [`send`](Self::send) with an optional reasoning `variant` and attachments.
    pub async fn send_turn(
        &self,
        session: &ChatSessionId,
        text: &str,
        variant: Option<&str>,
        attachments: &[super::ChatAttachment],
    ) -> Result<ChatSendReceipt, SpiritError> {
        let text = validate_user_text(text)?;
        super::validate_attachments(attachments)?;
        if let Some(variant) = variant {
            super::validate_variant(variant)?;
        }
        let (mut native, mut stored_endpoint, setup, stackspirit_context, access, writer) = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?;
            let setup = session.is_bundled() || record.engine_backed;
            if !record.attached {
                return Err(chat_not_started_error());
            }
            match record.state {
                ChatSessionState::Streaming => return Err(chat_busy_error()),
                ChatSessionState::Ready => {}
                _ => return Err(chat_not_started_error()),
            }
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            let context = record
                .engine_backed
                .then(|| {
                    record
                        .known
                        .clone()
                        .map(|known| (known, record.stackspirit_mcp_wired))
                })
                .flatten();
            (
                record.native_session_id.clone(),
                endpoint,
                setup,
                context,
                record.access,
                record.writer.clone(),
            )
        };
        if !setup && let Some(writer) = &writer {
            // The lease is the authority, not a stale `access` string. This is also the
            // pre-send watch: it runs before every turn and flips a replaced lease
            // read-only before any bytes are written.
            let view = writer.check_lease().await;
            if view.state != ChatWriterState::Held || access != ChatAccess::Owner {
                return Err(ChatWriterError::ReadOnly.into());
            }
            if let Some(updated) = writer.endpoint_snapshot() {
                // The watch re-resolved the home endpoint. Keep the fresh URL/auth even
                // when an engine restart kept the same port; the pump below restarts on
                // a changed port from the updated endpoint.
                let mut effective = self.inner.orchestrator_endpoint(updated)?;
                effective.api_prefix = stored_endpoint.api_prefix;
                stored_endpoint = effective;
            }
        }
        let endpoint = if setup {
            let port = self.inner.ensure_engine().await?;
            self.inner.check_health(port).await?;
            let mut endpoint = self.inner.engine_endpoint(session, port);
            endpoint.api_prefix = if endpoint.port == stored_endpoint.port {
                stored_endpoint.api_prefix
            } else {
                self.inner.detect_api_prefix(&endpoint).await
            };
            if endpoint.port != stored_endpoint.port {
                // A restarted engine forgot the dynamically registered `stackspirit` MCP server.
                if let Some((known, _)) = &stackspirit_context {
                    let wired = self.inner.register_stackspirit_mcp(&endpoint, known).await;
                    let mut state = self.inner.state.lock().await;
                    if let Some(record) = state.sessions.get_mut(session) {
                        record.stackspirit_mcp_wired = wired;
                    }
                }
                match self.inner.get_native_session(&endpoint, &native).await {
                    Ok(()) => {}
                    Err(error) if error.code == SpiritErrorCode::NotFound => {
                        self.inner.remove_session(session).await;
                        return Err(session_lost_error());
                    }
                    Err(error) => return Err(error),
                }
            }
            endpoint
        } else {
            match self
                .inner
                .get_native_session(&stored_endpoint, &native)
                .await
            {
                Ok(()) => stored_endpoint,
                Err(error) if error.code == SpiritErrorCode::NotFound => {
                    // The app recreated its session (restart, resume). A live
                    // orchestrator is re-probed and adopted, never declared lost.
                    let (adopted_endpoint, adopted_native) =
                        self.adopt_live_native(session).await?;
                    native = adopted_native;
                    adopted_endpoint
                }
                Err(error) => return Err(error),
            }
        };
        // The setup assistant defaults to the first verified free runtime model when the
        // owner has not saved a choice. A StackSpirit orchestrator owns its own OpenCode config,
        // so no model is invented or copied from the setup engine; the message omits
        // `model` and lets the orchestrator choose.
        let model = if setup {
            Some(
                self.inner
                    .resolve_setup_model()
                    .await?
                    .ok_or_else(no_model_error)?,
            )
        } else {
            None
        };

        let now = self.inner.clock.now();
        // OpenCode validates outgoing message ids and rejects anything that does not
        // start with `msg`. It echoes this id in the native log, so the optimistic
        // message upserts by id instead of appearing twice.
        let user = ChatMessage::user(format!("msg_{}", Ulid::generate()), &text, now);
        let (view, turn_seq, unseen) = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            match record.state {
                ChatSessionState::Streaming => return Err(chat_busy_error()),
                ChatSessionState::Ready => {}
                _ => return Err(chat_not_started_error()),
            }
            // Cross-surface turns seen on take-over ride along exactly once, on the first
            // turn after it. This also covers paired sessions (`!setup`), the only ones
            // `take_over` runs on.
            let unseen = if matches!(session, ChatSessionId::Setup | ChatSessionId::Local) {
                None
            } else {
                record
                    .unseen_context
                    .take()
                    .map(|turns| unseen_context_prompt(&turns))
            };
            record.endpoint = Some(endpoint.clone());
            record.state = ChatSessionState::Streaming;
            record.error = None;
            record.retry = None;
            record.active_turn = Some(user.id.clone());
            record.mapper.register_user_message(user.id.clone());
            record.turn_completed = false;
            record.turn_cancelled = false;
            record.turn_seq = record.turn_seq.saturating_add(1);
            record.last_event_at = Some(now);
            (
                self.inner.view_for(session, record),
                record.turn_seq,
                unseen,
            )
        };
        self.inner.clone().emit_session(view).await;
        let user_event = user.clone();
        let session_for_event = session.clone();
        self.inner
            .clone()
            .emit_with(move |events| events.message(session_for_event, user_event))
            .await;

        // An orchestrator owns its model and effort: a send never carries either.
        let variant = if setup { variant } else { None };
        let mut body = message_body(model.as_ref(), &text, &user.id, variant, attachments);
        if matches!(session, ChatSessionId::Setup) {
            body = with_system_prompt(&body, crate::engine::process::SETUP_SYSTEM_PROMPT);
        } else if setup && !matches!(session, ChatSessionId::Local) {
            // A Local chat is app-owned and carries neither the setup nor an
            // orchestrator prompt.
            let context = stackspirit_context
                .as_ref()
                .map(|(known, wired)| (known, *wired));
            let mut prompt = orchestrator_system_prompt(session, context);
            if let Some(unseen) = unseen.as_deref() {
                prompt.push_str(unseen);
            }
            body = with_system_prompt(&body, &prompt);
        } else if let Some(unseen) = unseen.as_deref() {
            body = with_system_prompt(&body, unseen.trim_start());
        }
        ensure_pump(&self.inner, &endpoint);
        spawn_turn(
            self.inner.clone(),
            endpoint,
            native,
            session.clone(),
            body,
            turn_seq,
            unseen,
        );
        Ok(ChatSendReceipt {
            session: session.clone(),
            message: user,
            accepted: true,
        })
    }

    /// Takes the StackSpirit writer lease for an attached orchestrator session.
    ///
    /// `takeover` is the owner's explicit confirmation that a live holder may be
    /// replaced; it is the only case that passes `--takeover`. The command/bridge layer
    /// is Phase 2; this is the core action those commands will forward.
    pub async fn take_over(
        &self,
        session: &ChatSessionId,
        takeover: bool,
    ) -> Result<ChatSessionView, SpiritError> {
        if session.is_bundled() || self.is_engine_backed(session).await {
            return Err(ChatWriterError::HarnessNotWired.into());
        }
        let (writer, endpoint, mut native, stackspirit_session_id) = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?;
            if !record.attached {
                return Err(chat_not_started_error());
            }
            let writer = record
                .writer
                .clone()
                .ok_or(ChatWriterError::WriterNotConfigured)?;
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            (
                writer,
                endpoint,
                record.native_session_id.clone(),
                record.stackspirit_session_id.clone(),
            )
        };
        // The attach grant must name the live native session: a vanished id is adopted
        // first so the lease targets the session the app actually serves (ss-255).
        match self.inner.get_native_session(&endpoint, &native).await {
            Ok(()) => {}
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                let (_, adopted) = self.adopt_live_native(session).await?;
                native = adopted;
            }
            // An unreachable endpoint is reported by the attach itself.
            Err(_) => {}
        }
        // An explicit, rare action: always read the catalog fresh, not from the short cache.
        self.inner.clone().refresh_catalog(true).await;
        let writer_view = writer
            .take_over(takeover)
            .await
            .map_err(SpiritError::from)?;
        if writer_view.state != ChatWriterState::Held {
            return self
                .inner
                .current_view(session)
                .await
                .ok_or_else(|| ChatWriterError::AttachFailed.spirit());
        }
        let resolved = writer
            .endpoint_snapshot()
            .ok_or_else(|| ChatWriterError::AttachFailed.spirit())?;
        let ownership = writer.ownership();
        let mut effective = self.inner.orchestrator_endpoint(resolved)?;
        effective.api_prefix = endpoint.api_prefix;
        let body = match self.inner.read_log(&effective, &native).await {
            Ok(body) => body,
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                // The app recreated its session while the lease was taken: adopt the
                // live one (the lease follows it) and retry once.
                let (adopted_endpoint, adopted_native) = self.adopt_live_native(session).await?;
                effective = adopted_endpoint;
                native = adopted_native;
                self.inner.read_log(&effective, &native).await?
            }
            Err(error) => return Err(error),
        };
        let (history, unseen) = self
            .inner
            .history_with_unseen(&body, stackspirit_session_id.as_deref())
            .await;
        let usage = self.inner.usage_from_log(&body, false);
        let now = self.inner.clock.now();
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            record.endpoint = Some(effective.clone());
            record.access = ChatAccess::Owner;
            record.ownership = ownership;
            record.usage = usage;
            record.unseen_context = (!unseen.is_empty()).then_some(unseen);
            record.error = None;
            if record.state != ChatSessionState::Streaming {
                record.state = ChatSessionState::Ready;
                record.active_turn = None;
            }
            record.turn_completed = false;
            record.retry = None;
            record.turn_cancelled = false;
            record.turn_seq = record.turn_seq.saturating_add(1);
            record.last_event_at = Some(now);
            record.applier.replace_log(history);
            record.applier.observe_revision(self.inner.bus.revision());
            record.mapper.reset_from_messages(record.applier.messages());
            self.inner.view_for(session, record)
        };
        let view = self.inner.clone().emit_session(view).await;
        ensure_pump(&self.inner, &effective);
        self.inner.clone().sync_permissions(session).await;
        self.inner.clone().sync_status(session).await;
        Ok(self.inner.current_view(session).await.unwrap_or(view))
    }

    /// Forces a catalog re-read and re-emits every open chat when the list changed.
    ///
    /// The app calls this when a provider is added, removed or connected.
    pub async fn refresh_catalogs(&self) {
        self.inner.clone().refresh_catalog(true).await;
    }

    /// Releases the writer lease and returns the read-only session view.
    ///
    /// Release is not Stop: a running turn may continue on the orchestrator.
    pub async fn release_writer(
        &self,
        session: &ChatSessionId,
    ) -> Result<ChatSessionView, SpiritError> {
        self.release_writer_with(session, true).await
    }

    /// Leaves the writer session because the app is quitting. Nothing is released: the lease
    /// stays recorded (it turns `stale`) and the "this install held it" marker stays, so the
    /// next launch reclaims the session without a click.
    pub async fn leave_writer_on_exit(
        &self,
        session: &ChatSessionId,
    ) -> Result<ChatSessionView, SpiritError> {
        self.release_writer_with(session, false).await
    }

    async fn release_writer_with(
        &self,
        session: &ChatSessionId,
        explicit: bool,
    ) -> Result<ChatSessionView, SpiritError> {
        if session.is_bundled() || self.is_engine_backed(session).await {
            return Err(ChatWriterError::HarnessNotWired.into());
        }
        let writer = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?
                .writer
                .clone()
        };
        let Some(writer) = writer else {
            return self
                .inner
                .current_view(session)
                .await
                .ok_or_else(chat_not_started_error);
        };
        if explicit {
            writer.release().await;
        } else {
            writer.leave_on_exit().await;
        }
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            record.access = ChatAccess::ReadOnly;
            record.ownership = None;
            record.unseen_context = None;
            self.inner.view_for(session, record)
        };
        let view = self.inner.clone().emit_session(view).await;
        Ok(self.inner.current_view(session).await.unwrap_or(view))
    }

    /// Re-runs the writer probe and republishes the session view.
    ///
    /// The chat view calls this on open, focus and resume. It never spawns an attach.
    pub async fn probe_writer(
        &self,
        session: &ChatSessionId,
    ) -> Result<ChatSessionView, SpiritError> {
        if session.is_bundled() || self.is_engine_backed(session).await {
            return Err(ChatWriterError::HarnessNotWired.into());
        }
        let writer = {
            let state = self.inner.state.lock().await;
            state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?
                .writer
                .clone()
        };
        let writer = writer.ok_or(ChatWriterError::WriterNotConfigured)?;
        writer.probe().await;
        let view = self
            .inner
            .current_view(session)
            .await
            .ok_or_else(chat_not_started_error)?;
        let view = self.inner.clone().emit_session(view).await;
        Ok(view)
    }

    /// The safe writer view for one session, when the provider installs a manager.
    pub async fn writer_view(&self, session: &ChatSessionId) -> Option<ChatWriterView> {
        let state = self.inner.state.lock().await;
        state
            .sessions
            .get(session)
            .and_then(|record| record.writer.as_ref().map(|writer| writer.view()))
    }

    /// Answers one pending OpenCode permission request and returns the refreshed view.
    ///
    /// Nothing is approved implicitly; this is only called from an owner click.
    pub async fn reply_permission(
        &self,
        session: &ChatSessionId,
        permission_id: &str,
        decision: ChatPermissionDecision,
    ) -> Result<ChatSessionView, SpiritError> {
        self.inner
            .clone()
            .reply_permission(session, permission_id, decision)
            .await
    }

    /// Aborts the current turn when supported and returns the stopped view.
    ///
    /// Stop is a turn control, not a session teardown: the native session stays attached,
    /// `active_turn`, `retry` and `pending_permissions` are cleared, and the background
    /// turn is invalidated so no late text can reopen it. The view keeps reporting
    /// [`ChatSessionState::Stopped`] (the documented "the owner stopped the turn" state)
    /// and the legacy `closed`/`stopped` notice; clients re-attach to the same native
    /// session for the next turn, so the composer is usable without a Start click.
    ///
    /// When the engine does not confirm the abort, the view carries a non-fatal
    /// `stop_unconfirmed` notice instead of pretending the turn stopped.
    pub async fn stop(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        let now = self.inner.clock.now();
        let (native, endpoint, streaming) = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            let streaming = record.state == ChatSessionState::Streaming;
            // Mark the turn cancelled before the abort request so a racing send cannot
            // start a second turn while the first abort is in flight, and invalidate the
            // background POST so its late response cannot overwrite the stopped view.
            record.state = ChatSessionState::Stopped;
            record.attached = true;
            record.active_turn = None;
            record.turn_completed = true;
            record.turn_cancelled = true;
            record.turn_seq = record.turn_seq.saturating_add(1);
            record.retry = None;
            record.pending_permissions.clear();
            record.last_event_at = Some(now);
            record.error = None;
            (record.native_session_id.clone(), endpoint, streaming)
        };
        let confirmed = if streaming {
            self.inner.abort(&endpoint, &native).await.unwrap_or(false)
        } else {
            true
        };
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            record.error = if confirmed {
                None
            } else {
                Some(stop_unconfirmed_error())
            };
            self.inner.view_for(session, record)
        };
        let view = self.inner.clone().emit_session(view).await;
        // The pinned 1.19.5 contract emits this notice on Stop, and existing clients
        // (and tests) rely on it. The session record stays attached, so a client that
        // wants another turn re-attaches; a real teardown uses the other close reasons.
        self.inner
            .clone()
            .emit_with(|events| events.closed(session.clone(), ChatCloseReason::Stopped))
            .await;
        Ok(view)
    }

    /// Switches the setup assistant's model and returns the updated view.
    ///
    /// The explicit owner choice is persisted by the engine adapter. An orchestrator
    /// session owns its own model config, so switching it here is refused rather than
    /// pretending the app can change it.
    pub async fn set_model(
        &self,
        session: &ChatSessionId,
        model_id: &str,
    ) -> Result<ChatSessionView, SpiritError> {
        let model_id = validate_model_id(model_id)?;
        if !session.is_bundled() && !self.is_engine_backed(session).await {
            return self.switch_orchestrator_model(session, &model_id).await;
        }
        {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .filter(|record| record.attached)
                .ok_or_else(chat_not_started_error)?;
            if record.endpoint.is_none() {
                return Err(chat_not_started_error());
            }
        }
        self.inner
            .engine
            .select_model(&model_id, true)
            .await
            .map_err(|error| error.with_hint("Choose an available model and retry."))?;
        let view = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?;
            self.inner.view_for(session, record)
        };
        Ok(self.inner.clone().emit_session(view).await)
    }

    /// Switches an orchestrator's model through the OpenCode v2 session model endpoint.
    ///
    /// Only the app that holds the writer lease may do this; any other state is the
    /// existing `chat_model_gated` refusal. The server appends the `model-switched` item;
    /// the seat follows the accepted choice and the session view is re-emitted.
    async fn switch_orchestrator_model(
        &self,
        session: &ChatSessionId,
        model_id: &str,
    ) -> Result<ChatSessionView, SpiritError> {
        let (native, endpoint, held) = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .filter(|record| record.attached)
                .ok_or_else(chat_model_switch_gated_error)?;
            let held = record.access == ChatAccess::Owner
                && record
                    .writer
                    .as_ref()
                    .is_some_and(|writer| writer.view().state == ChatWriterState::Held);
            (
                record.native_session_id.clone(),
                record.endpoint.clone(),
                held,
            )
        };
        if !held {
            return Err(chat_model_switch_gated_error());
        }
        let endpoint = endpoint.ok_or_else(chat_not_started_error)?;
        if !endpoint.api_prefix {
            return Err(model_selection_unavailable_error());
        }
        let available = self.inner.engine.available_models();
        let target = available
            .iter()
            .find(|model| model.id == model_id)
            .map(|model| ChatTurnModel {
                provider: model.provider.clone(),
                id: model_id
                    .strip_prefix(&format!("{}/", model.provider))
                    .unwrap_or(model_id)
                    .to_owned(),
            })
            .or_else(|| {
                model_id
                    .split_once('/')
                    .map(|(provider, id)| ChatTurnModel {
                        provider: provider.to_owned(),
                        id: id.to_owned(),
                    })
            })
            .ok_or_else(|| {
                SpiritError::invalid_input("model_id", "choose a model as provider/model")
            })?;
        let model = json!({ "id": target.id, "providerID": target.provider });
        let body = serde_json::to_vec(&json!({ "model": model }))
            .map_err(|_| engine_request_error("could not encode the model"))?;
        let path = format!("/session/{}/model", safe_native_id(&native)?);
        let response = self
            .inner
            .request("POST", endpoint, path, Some(body), SESSION_TIMEOUT)
            .await?;
        if response.status == 404 {
            return Err(session_lost_error());
        }
        ensure_success(&response)?;
        let view = {
            let mut state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            record.observed_model = Some(target);
            self.inner.view_for(session, record)
        };
        Ok(self.inner.clone().emit_session(view).await)
    }

    /// Compacts the active session's LLM context.
    ///
    /// OpenCode 2.x: `POST /api/session/:id/compact`; 1.x (or a 404/405 from 2.x):
    /// `POST /session/:id/summarize`. An orchestrator session needs the writer lease
    /// (read-only surfaces cannot compact). Afterwards the log and usage are re-read and
    /// the refreshed view is emitted so the context ring reflects the compacted state.
    /// For orchestrators with a StackSpirit session id the gateway is told best-effort.
    pub async fn compact(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        self.compact_with(session, true).await
    }

    /// Compacts the native context. `notify_gateway` is false when the StackSpirit capsule was
    /// already folded (the model called `session_compact`), so no second capsule is made.
    async fn compact_with(
        &self,
        session: &ChatSessionId,
        notify_gateway: bool,
    ) -> Result<ChatSessionView, SpiritError> {
        let engine_backed = self.is_engine_backed(session).await;
        let (native, endpoint, stackspirit_session_id) = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .filter(|record| record.attached)
                .ok_or_else(chat_not_started_error)?;
            if !session.is_bundled() && !engine_backed {
                let held = record.access == ChatAccess::Owner
                    && record
                        .writer
                        .as_ref()
                        .is_some_and(|writer| writer.view().state == ChatWriterState::Held);
                if !held {
                    return Err(SpiritError::new(
                        SpiritErrorCode::Conflict,
                        "chat_compact_gated: only the surface holding the writer lease can compact",
                    )
                    .with_hint("Take over the session, then compact."));
                }
            }
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            (
                record.native_session_id.clone(),
                endpoint,
                record.stackspirit_session_id.clone(),
            )
        };
        let safe = safe_native_id(&native)?;
        let mut response = None;
        if endpoint.api_prefix {
            let reply = self
                .inner
                .request(
                    "POST",
                    endpoint.clone(),
                    format!("/session/{safe}/compact"),
                    Some(b"{}".to_vec()),
                    SESSION_TIMEOUT,
                )
                .await?;
            if !matches!(reply.status, 404 | 405) {
                response = Some(reply);
            }
        }
        let response = match response {
            Some(response) => response,
            None => {
                self.inner
                    .request(
                        "POST",
                        ChatEndpoint {
                            api_prefix: false,
                            ..endpoint.clone()
                        },
                        format!("/session/{safe}/summarize"),
                        Some(b"{}".to_vec()),
                        SESSION_TIMEOUT,
                    )
                    .await?
            }
        };
        if response.status == 404 {
            return Err(session_lost_error());
        }
        ensure_success(&response)?;
        if notify_gateway
            && !session.is_bundled()
            && let Some(id) = stackspirit_session_id.as_deref()
        {
            self.inner.resolver.compact_session(id).await;
        }
        self.inner.clone().reload_log(session, false).await;
        // OpenCode has not emitted a post-compaction turn yet: estimate the context from the
        // compacted summary (last assistant message) and push it to the DB best-effort.
        let mut estimated = None;
        let view = {
            let mut state = self.inner.state.lock().await;
            let limit = self.inner.selected_context_limit();
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            if record
                .usage
                .as_ref()
                .is_none_or(|usage| usage.context_tokens_used.is_none())
            {
                let tokens = estimate_summary_tokens(record.applier.messages());
                let mut usage = record.usage.clone().unwrap_or_default();
                usage.context_tokens_used = Some(tokens);
                usage.context_percent = None;
                usage.context_remaining = None;
                if usage.context_limit.is_none() && session.is_bundled() {
                    usage.context_limit = limit.filter(|limit| *limit > 0);
                }
                let usage = usage.with_context_limit(None);
                record.usage = Some(usage.clone());
                estimated = Some(usage);
            }
            self.inner.view_for(session, record)
        };
        if let (Some(usage), Some(sink), Some(id)) = (
            estimated,
            self.inner.telemetry.clone(),
            stackspirit_session_id.clone(),
        ) {
            let telemetry = telemetry_from_usage(&usage);
            tokio::spawn(async move {
                sink.push(&id, &telemetry).await;
            });
        }
        Ok(self.inner.clone().emit_session(view).await)
    }

    /// Reads the active native log, newest page first.
    pub async fn log(
        &self,
        session: &ChatSessionId,
        query: &ChatLogQuery,
    ) -> Result<ChatLogPage, SpiritError> {
        let (native, endpoint, stackspirit_session_id) = {
            let state = self.inner.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?;
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            (
                record.native_session_id.clone(),
                endpoint,
                record.stackspirit_session_id.clone(),
            )
        };
        let body = match self.inner.read_log(&endpoint, &native).await {
            Ok(body) => body,
            Err(error) if error.code == SpiritErrorCode::NotFound && !session.is_bundled() => {
                // The app recreated its session: adopt the live one and retry once.
                let (adopted_endpoint, adopted_native) = self.adopt_live_native(session).await?;
                self.inner
                    .read_log(&adopted_endpoint, &adopted_native)
                    .await?
            }
            Err(error) if error.code == SpiritErrorCode::NotFound => {
                self.inner.remove_session(session).await;
                return Err(session_lost_error());
            }
            Err(error) => return Err(error),
        };
        let messages = self
            .inner
            .history_messages(&body, stackspirit_session_id.as_deref())
            .await;
        if !session.is_bundled()
            && let Some(observed) = session_model_from_log(&body)
        {
            let changed_view = {
                let mut state = self.inner.state.lock().await;
                state.sessions.get_mut(session).and_then(|record| {
                    (!record.engine_backed && record.observed_model.as_ref() != Some(&observed))
                        .then(|| {
                            record.observed_model = Some(observed);
                            self.inner.view_for(session, record)
                        })
                })
            };
            if let Some(view) = changed_view {
                self.inner.clone().emit_session(view).await;
            }
        }
        page_messages(messages, query)
    }
}

#[async_trait]
impl ChatTransport for LocalChatProvider {
    async fn start(&self, input: ChatStartInput) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::start(self, &input).await
    }

    async fn attach(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::attach(self, session).await
    }

    async fn send(
        &self,
        session: &ChatSessionId,
        text: &str,
    ) -> Result<ChatSendReceipt, SpiritError> {
        LocalChatProvider::send(self, session, text).await
    }

    async fn send_turn(
        &self,
        session: &ChatSessionId,
        text: &str,
        variant: Option<&str>,
        attachments: &[super::ChatAttachment],
    ) -> Result<ChatSendReceipt, SpiritError> {
        LocalChatProvider::send_turn(self, session, text, variant, attachments).await
    }

    async fn stop(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::stop(self, session).await
    }

    async fn provision_orchestrator(&self, project: &str) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::provision_orchestrator(self, project).await
    }

    async fn set_model(
        &self,
        session: &ChatSessionId,
        model_id: &str,
    ) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::set_model(self, session, model_id).await
    }

    async fn log(
        &self,
        session: &ChatSessionId,
        query: &ChatLogQuery,
    ) -> Result<ChatLogPage, SpiritError> {
        LocalChatProvider::log(self, session, query).await
    }

    async fn compact(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        LocalChatProvider::compact(self, session).await
    }
}

impl Inner {
    fn view_for(&self, session: &ChatSessionId, record: &SessionRecord) -> ChatSessionView {
        // The setup assistant shows the bundled engine's selected model and its verified
        // usable list. A StackSpirit orchestrator owns its own config, so the core neither copies
        // the setup model nor invents an orchestrator model list.
        let (model, available_models) = if session.is_bundled() || record.engine_backed {
            (
                self.engine.selected_model(),
                Some(self.engine.available_models()),
            )
        } else {
            // The seat shows the orchestrator's own model, read from its session. With no
            // readable model it stays empty ("Orchestrator default"); the app's catalog
            // default is never shown. The catalog is only the list a writer may switch to.
            let available = self.engine.available_models();
            let model = record
                .observed_model
                .as_ref()
                .map(|observed| model_view_for(observed, &available));
            (model, Some(available))
        };
        let harness = if session.is_bundled() || record.engine_backed {
            None
        } else {
            record.app.clone()
        };
        // The bundled engine is the app's own single writer. A StackSpirit orchestrator reports
        // the document's owner and writability exactly; absent metadata stays read-only.
        // When a writer manager is installed, the lease is the authority: `access: owner`
        // alone never makes the session writable, and a lost lease is read-only even if
        // the last resolved document named this surface.
        let writer = record.writer.as_ref().map(|writer| writer.view());
        let (ownership, access) = if session.is_bundled() || record.engine_backed {
            (None, ChatAccess::Owner)
        } else if let Some(writer_view) = &writer {
            let access = if writer_view.state == ChatWriterState::Held
                && record.access == ChatAccess::Owner
            {
                ChatAccess::Owner
            } else {
                ChatAccess::ReadOnly
            };
            let ownership = if writer_view.state == ChatWriterState::Held {
                record
                    .ownership
                    .clone()
                    .or_else(|| record.writer.as_ref().and_then(|writer| writer.ownership()))
            } else {
                record
                    .writer
                    .as_ref()
                    .and_then(|writer| writer.observed_ownership())
            };
            (ownership, access)
        } else {
            (record.ownership.clone(), record.access)
        };
        ChatSessionView {
            session: session.clone(),
            location: ChatSessionLocation::Local,
            state: record.state,
            attached: record.attached,
            streaming_supported: self.stream_support.is_supported(),
            model,
            available_models,
            usage: record.usage.clone(),
            started_at: record.started_at,
            last_event_at: record.last_event_at,
            error: record.error.clone(),
            pending_permissions: (!record.pending_permissions.is_empty())
                .then(|| record.pending_permissions.clone()),
            retry: record.retry.clone(),
            ownership,
            access,
            writer,
            harness,
        }
    }

    /// Rebinds every bundled-engine session to the engine's current port, replaces the
    /// stale-port pump, and emits refreshed `Ready` views with the current model list.
    async fn rebind_engine_sessions(self: Arc<Self>) {
        let sessions: Vec<ChatSessionId> = {
            let state = self.state.lock().await;
            state
                .sessions
                .iter()
                .filter(|(session, record)| session.is_bundled() || record.engine_backed)
                .map(|(session, _)| session.clone())
                .collect()
        };
        if sessions.is_empty() {
            return;
        }
        // An unready or external engine still gets a fresh model list below.
        if let Ok(port) = self.engine.ensure_ready().await
            && !matches!(self.engine.status().choice, EngineChoice::External { .. })
        {
            let endpoint = ChatEndpoint::engine(port, &self.workspace);
            let mut moved = Vec::new();
            let mut attached = false;
            {
                let mut state = self.state.lock().await;
                for session in &sessions {
                    if let Some(record) = state.sessions.get_mut(session) {
                        if record.endpoint.as_ref().map(|e| e.port) != Some(port) {
                            moved.push(session.clone());
                        }
                        record.endpoint = Some(self.engine_endpoint(session, port));
                        attached |= record.attached;
                    }
                }
            }
            if attached {
                ensure_pump(&self, &endpoint);
            }
            // A session left in Connecting/Error by the dead port is Ready again once the
            // new stream is up; the pump's connect handler reloads the log and syncs.
            let now = self.clock.now();
            let mut state = self.state.lock().await;
            for session in &moved {
                if let Some(record) = state.sessions.get_mut(session)
                    && record.attached
                    && matches!(
                        record.state,
                        ChatSessionState::Connecting | ChatSessionState::Error
                    )
                    && record.error.as_ref().is_none_or(is_stream_lost)
                {
                    record.state = ChatSessionState::Ready;
                    record.error = None;
                    record.last_event_at = Some(now);
                }
            }
        }
        for session in &sessions {
            if let Some(view) = self.current_view(session).await {
                self.clone().emit_session(view).await;
            }
        }
    }

    /// True when the bundled engine is now reachable on a port other than `port`.
    async fn engine_moved_from(&self, port: u16) -> bool {
        self.engine
            .ensure_ready()
            .await
            .is_ok_and(|current| current != port)
            && !matches!(self.engine.status().choice, EngineChoice::External { .. })
    }

    /// Reads the engine catalog fresh (unless it was read within [`CATALOG_TTL`], or
    /// `force`), and when the list differs from what the views last showed, re-emits every
    /// attached session so open chats show the change without navigation.
    async fn refresh_catalog(self: Arc<Self>, force: bool) {
        {
            let mut catalog = self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !force
                && catalog
                    .refreshed_at
                    .is_some_and(|at| at.elapsed() < CATALOG_TTL)
            {
                return;
            }
            catalog.refreshed_at = Some(Instant::now());
        }
        self.engine.refresh_models().await;
        let available = self.engine.available_models();
        let changed = {
            let mut catalog = self
                .catalog
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = catalog
                .published
                .as_ref()
                .is_some_and(|old| *old != available);
            catalog.published = Some(available);
            changed
        };
        if !changed {
            return;
        }
        let views: Vec<ChatSessionView> = {
            let state = self.state.lock().await;
            state
                .sessions
                .iter()
                .filter(|(_, record)| record.attached)
                .map(|(session, record)| self.view_for(session, record))
                .collect()
        };
        for view in views {
            self.clone().emit_session(view).await;
        }
    }

    async fn current_view(&self, session: &ChatSessionId) -> Option<ChatSessionView> {
        let state = self.state.lock().await;
        state
            .sessions
            .get(session)
            .map(|record| self.view_for(session, record))
    }

    /// Reads `GET /permission`, keeps the entries for this session's native id and
    /// publishes the view when the pending set changed. Errors are ignored: the SSE
    /// events remain the primary signal and this is a best-effort reconciliation.
    async fn sync_permissions(self: Arc<Self>, session: &ChatSessionId) {
        let (endpoint, native) = {
            let state = self.state.lock().await;
            let Some(record) = state.sessions.get(session) else {
                return;
            };
            let Some(endpoint) = record.endpoint.clone() else {
                return;
            };
            (endpoint, record.native_session_id.clone())
        };
        let mut response = None;
        if endpoint.api_prefix {
            if let Ok(safe_native) = safe_native_id(&native) {
                if let Ok(v2) = self
                    .request(
                        "GET",
                        endpoint.clone(),
                        format!("/session/{safe_native}/permission"),
                        None,
                        SESSION_TIMEOUT,
                    )
                    .await
                {
                    if !matches!(v2.status, 404 | 405) {
                        response = Some(v2);
                    }
                }
            }
        }
        let response = match response {
            Some(response) => response,
            None => {
                let Ok(response) = self
                    .request(
                        "GET",
                        endpoint,
                        "/permission".to_owned(),
                        None,
                        SESSION_TIMEOUT,
                    )
                    .await
                else {
                    return;
                };
                response
            }
        };
        if !(200..300).contains(&response.status) {
            return;
        }
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native {
                return;
            }
            let mut found = parse_permissions(&response.body, &native, now);
            for prompt in &mut found {
                if let Some(existing) = record
                    .pending_permissions
                    .iter()
                    .find(|existing| existing.id == prompt.id)
                {
                    prompt.created_at = existing.created_at;
                }
            }
            if found == record.pending_permissions {
                return;
            }
            record.pending_permissions = found;
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        self.emit_session(view).await;
    }

    /// Reads `GET /session/status`, keeps the entry for this session's native id and
    /// publishes the view when the retry state changed.
    ///
    /// This is the attach-time fallback: a session already sleeping in a retry loop must
    /// show its notice before the next SSE frame. An unreadable or unsupported response
    /// is ignored instead of clearing a retry the stream already delivered.
    async fn sync_status(self: Arc<Self>, session: &ChatSessionId) {
        let (endpoint, native) = {
            let state = self.state.lock().await;
            let Some(record) = state.sessions.get(session) else {
                return;
            };
            let Some(endpoint) = record.endpoint.clone() else {
                return;
            };
            (endpoint, record.native_session_id.clone())
        };
        let v2 = endpoint.api_prefix;
        // 2.x has no `/session/status` (it parses `status` as a session id and answers
        // 400); `/session/active` lists the sessions with a running drain instead.
        let path = if v2 {
            "/session/active"
        } else {
            "/session/status"
        };
        let Ok(response) = self
            .request("GET", endpoint, path.to_owned(), None, SESSION_TIMEOUT)
            .await
        else {
            return;
        };
        if !(200..300).contains(&response.status) {
            return;
        }
        if v2 {
            self.apply_active_sessions(session, &native, &response.body)
                .await;
            return;
        }
        let Ok(retry) = parse_session_status_map(&response.body, &native) else {
            return;
        };
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native
                || matches!(
                    record.state,
                    ChatSessionState::Stopped | ChatSessionState::Error
                )
            {
                return;
            }
            if retry == record.retry {
                return;
            }
            let had_retry = record.retry.is_some();
            record.retry = retry;
            if record.retry.is_some() {
                record.state = ChatSessionState::Streaming;
            } else if had_retry
                && record.active_turn.is_none()
                && record.state == ChatSessionState::Streaming
            {
                record.state = ChatSessionState::Ready;
            }
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        self.emit_session(view).await;
    }

    /// Applies a 2.x `GET /session/active` body: a session present in `data` is busy, so
    /// the thinking state is real after an attach. Absence only clears a stale retry;
    /// the stream's idle event owns the return to ready.
    async fn apply_active_sessions(
        self: Arc<Self>,
        session: &ChatSessionId,
        native: &str,
        body: &[u8],
    ) {
        let Ok(document) = serde_json::from_slice::<Value>(body) else {
            return;
        };
        let Some(active) = document.get("data").and_then(Value::as_object) else {
            return;
        };
        let busy = active.contains_key(native);
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native
                || matches!(
                    record.state,
                    ChatSessionState::Stopped | ChatSessionState::Error
                )
            {
                return;
            }
            if busy && record.state == ChatSessionState::Ready {
                record.state = ChatSessionState::Streaming;
            } else if !busy && record.retry.take().is_some() {
                if record.active_turn.is_none() && record.state == ChatSessionState::Streaming {
                    record.state = ChatSessionState::Ready;
                }
            } else {
                return;
            }
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        self.emit_session(view).await;
    }

    /// Answers one pending permission and returns the refreshed view.
    async fn reply_permission(
        self: Arc<Self>,
        session: &ChatSessionId,
        permission_id: &str,
        decision: ChatPermissionDecision,
    ) -> Result<ChatSessionView, SpiritError> {
        let id = safe_native_id(permission_id)
            .map_err(|_| SpiritError::invalid_input("permission", "invalid permission id"))?;
        let (endpoint, native) = {
            let state = self.state.lock().await;
            let record = state
                .sessions
                .get(session)
                .ok_or_else(chat_not_started_error)?;
            let endpoint = record
                .endpoint
                .clone()
                .ok_or_else(|| engine_not_ready_error("the local endpoint is not attached"))?;
            (endpoint, record.native_session_id.clone())
        };
        // A prompt the stream already delivered is authoritative; do not let a
        // transiently empty `GET /permission` erase it before the owner's reply. Only
        // reconcile when the id is unknown, so a request the stream missed can still be
        // discovered and answered.
        let was_known = {
            let state = self.state.lock().await;
            state.sessions.get(session).is_some_and(|record| {
                record
                    .pending_permissions
                    .iter()
                    .any(|prompt| prompt.id == permission_id)
            })
        };
        if !was_known {
            self.clone().sync_permissions(session).await;
        }
        let known = {
            let state = self.state.lock().await;
            state.sessions.get(session).is_some_and(|record| {
                record
                    .pending_permissions
                    .iter()
                    .any(|prompt| prompt.id == permission_id)
            })
        };
        if known {
            let safe_native = safe_native_id(&native)?;
            // OpenCode 2.x answers on `POST /api/session/:id/permission/:req/reply` with
            // `{decision}`, 1.x on `POST /permission/:id/reply` with `{reply}`, and older
            // engines on `POST /session/:id/permissions/:req` with `{response}`.
            let v2_route = (
                format!("/session/{safe_native}/permission/{id}/reply"),
                serde_json::to_vec(&json!({ "decision": decision.as_wire() })).unwrap_or_default(),
            );
            let v1_route = (
                format!("/permission/{id}/reply"),
                serde_json::to_vec(&json!({ "reply": decision.as_wire() })).unwrap_or_default(),
            );
            let legacy_route = (
                format!("/session/{safe_native}/permissions/{id}"),
                serde_json::to_vec(&json!({ "response": decision.as_wire() })).unwrap_or_default(),
            );
            let candidates = if endpoint.api_prefix {
                [v2_route, v1_route, legacy_route]
            } else {
                [v1_route, legacy_route, v2_route]
            };
            let mut answered = false;
            for (path, body) in candidates {
                let response = self
                    .request("POST", endpoint.clone(), path, Some(body), SESSION_TIMEOUT)
                    .await?;
                if matches!(response.status, 404 | 405) {
                    continue;
                }
                ensure_success(&response)?;
                answered = true;
                break;
            }
            if !answered {
                // None of the permission reply routes exist. Do not hide the card: the turn
                // is still waiting, and the owner must see that the answer was not sent.
                return Err(engine_request_error(
                    "the engine exposes no permission reply route",
                ));
            }
        }
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let record = state
                .sessions
                .get_mut(session)
                .ok_or_else(chat_not_started_error)?;
            record
                .pending_permissions
                .retain(|prompt| prompt.id != permission_id);
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        Ok(self.emit_session(view).await)
    }

    /// Returns a saved selection, or defaults to the first verified free model.
    ///
    /// A BYOK model is a legitimate fallback when the engine reports no free model. A
    /// zero-model engine returns `None`; no fake included model is ever constructed.
    async fn resolve_setup_model(&self) -> Result<Option<ChatModelView>, SpiritError> {
        if let Some(model) = self.engine.selected_model() {
            return Ok(Some(model));
        }
        let available = self.engine.available_models();
        let Some(preferred) = preferred_setup_model(&available) else {
            return Ok(None);
        };
        self.engine
            .select_model(&preferred.id, false)
            .await
            .map(Some)
    }

    /// Parses usage from a message log, resolving the context window from the model the
    /// log itself names (so orchestrators that own their model still get a real limit),
    /// falling back to the selected model's window for bundled sessions.
    fn usage_from_log(&self, body: &[u8], bundled: bool) -> Option<ChatUsageView> {
        let fallback = if bundled {
            self.selected_context_limit()
        } else {
            None
        };
        parse_usage_with_models(body, &self.engine.available_models(), fallback)
    }

    fn selected_context_limit(&self) -> Option<u64> {
        self.engine
            .selected_model()
            .and_then(|model| model.context_tokens)
    }

    async fn ensure_engine(&self) -> Result<u16, SpiritError> {
        if matches!(self.engine.status().choice, EngineChoice::External { .. }) {
            return Err(engine_external_error());
        }
        self.engine.ensure_ready().await
    }

    /// The workspace directory of one bundled-engine session: `workspaces/setup` for the
    /// setup chat, `workspaces/global` and `workspaces/project/<name>` for orchestrators.
    fn engine_directory(&self, session: &ChatSessionId) -> PathBuf {
        let root = self.workspace.parent().map(Path::to_path_buf);
        match (session, root) {
            (ChatSessionId::Global, Some(root)) => root.join("global"),
            (ChatSessionId::Project(name), Some(root)) => root.join("project").join(name),
            (ChatSessionId::Local, Some(root)) => root.join("local"),
            _ => self.workspace.clone(),
        }
    }

    fn engine_endpoint(&self, session: &ChatSessionId, port: u16) -> ChatEndpoint {
        if matches!(session, ChatSessionId::Setup) {
            ChatEndpoint::engine(port, &self.workspace)
        } else {
            ChatEndpoint::engine_in(port, self.engine_directory(session))
        }
    }

    /// Builds the transport endpoint for a resolved orchestrator, bridging Home ones.
    fn orchestrator_endpoint(
        &self,
        resolved: ResolvedEndpoint,
    ) -> Result<ChatEndpoint, SpiritError> {
        let bridge = (resolved.location == "home")
            .then_some(self.home_bridge.as_ref())
            .flatten();
        let name = resolved.name.clone();
        let mut endpoint = ChatEndpoint::orchestrator(resolved);
        if let Some(bridge) = bridge {
            let attached = bridge
                .attach(endpoint.port)
                .map_err(|reason| home_unreachable(&name, reason))?;
            endpoint.host = LoopbackHost::V4;
            endpoint.port = attached.local_port;
            endpoint.bridge_token = Some(Arc::new(attached.token));
        }
        Ok(endpoint)
    }

    async fn resolve_local_endpoint(
        &self,
        name: &str,
        expected_session_id: Option<&str>,
    ) -> Result<ResolvedEndpoint, SpiritError> {
        self.resolver.resolve(name, expected_session_id).await
    }

    async fn check_health(&self, port: u16) -> Result<(), SpiritError> {
        let response = self
            .request(
                "GET",
                ChatEndpoint::engine(port, &self.workspace),
                "/global/health".to_owned(),
                None,
                HEALTH_TIMEOUT,
            )
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(engine_not_ready_error(format!(
                "engine health returned HTTP {}",
                response.status
            )));
        }
        let Ok(document) = serde_json::from_slice::<Value>(&response.body) else {
            return Err(engine_not_ready_error(
                "engine health returned invalid JSON",
            ));
        };
        if document.get("healthy").and_then(Value::as_bool) != Some(true) {
            return Err(engine_not_ready_error("engine health reported unhealthy"));
        }
        Ok(())
    }

    async fn request(
        &self,
        method: &'static str,
        endpoint: ChatEndpoint,
        path: String,
        body: Option<Vec<u8>>,
        read_timeout: Duration,
    ) -> Result<ChatResponse, SpiritError> {
        tokio::task::spawn_blocking(move || {
            let result = http_request(&endpoint, method, &path, body.as_deref(), read_timeout);
            crate::engine::chat::diag::record(
                method,
                &path,
                result.as_ref().ok().map(|response| response.status),
            );
            result
        })
        .await
        .map_err(|_| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the local chat request could not run",
            )
        })?
    }

    async fn create_native_session(&self, endpoint: &ChatEndpoint) -> Result<String, SpiritError> {
        self.create_native_session_titled(endpoint, SETUP_TITLE)
            .await
    }

    /// Registers the `stackspirit` MCP server with the bundled engine for one project workspace
    /// (`PUT /api/experimental/mcp/stackspirit` on 2.x, `POST /mcp` on 1.x, scoped by the endpoint's directory). Returns false, without error, when
    /// the surface/socket are unknown or the engine refuses; the prompt then says so.
    ///
    /// Verified against the pinned OpenCode 1.19.5 sidecar: the dynamic registration works
    /// while the Setup deny-all config stays untouched, and a per-session `ask` rule
    /// overrides that deny-all for project sessions only.
    async fn register_stackspirit_mcp(
        &self,
        endpoint: &ChatEndpoint,
        known: &KnownOrchestratorSession,
    ) -> bool {
        let Some(command) = known.mcp_command() else {
            return false;
        };
        let legacy = json!({
            "name": "stackspirit",
            "config": { "type": "local", "command": command, "enabled": true },
        });
        let modern = json!({
            "config": { "type": "local", "command": command, "enabled": true },
        });
        let (Ok(legacy), Ok(modern)) = (serde_json::to_vec(&legacy), serde_json::to_vec(&modern))
        else {
            return false;
        };
        // OpenCode 2.x serves JSON only under `/api`; an unprefixed `POST /mcp` hits its HTML
        // shell, which answers 2xx without registering anything. Always resolve the prefix
        // here, so the Desktop-surface MCP replaces any inherited global `stackspirit` entry.
        let mut endpoint = endpoint.clone();
        endpoint.api_prefix = endpoint.api_prefix || self.detect_api_prefix(&endpoint).await;
        if endpoint.api_prefix {
            // 2.x: `PUT /api/experimental/mcp/:server` answers 204 No Content (or 2xx JSON).
            if let Ok(response) = self
                .request(
                    "PUT",
                    endpoint.clone(),
                    "/experimental/mcp/stackspirit".to_owned(),
                    Some(modern),
                    SESSION_TIMEOUT,
                )
                .await
            {
                if response.status == 204
                    || ((200..300).contains(&response.status)
                        && serde_json::from_slice::<Value>(&response.body).is_ok())
                {
                    return true;
                }
                if !matches!(response.status, 404 | 405) {
                    return false;
                }
            } else {
                return false;
            }
        }
        // 1.x (or 2.x without the experimental route): `POST /mcp` answers JSON.
        match self
            .request(
                "POST",
                endpoint,
                "/mcp".to_owned(),
                Some(legacy),
                SESSION_TIMEOUT,
            )
            .await
        {
            // A real registration answers JSON; a 2xx HTML shell is not a registration.
            Ok(response) => {
                (200..300).contains(&response.status)
                    && serde_json::from_slice::<Value>(&response.body).is_ok()
            }
            Err(_) => false,
        }
    }

    /// Creates a project/global orchestrator session on the bundled engine. Unlike the setup
    /// chat it keeps OpenCode's default tool access: every permission is `ask`, so the
    /// owner answers each prompt in the permission card instead of the tools being denied.
    async fn create_orchestrator_session(
        &self,
        endpoint: &ChatEndpoint,
        title: &str,
    ) -> Result<String, SpiritError> {
        self.create_native_session_with(
            endpoint,
            json!({
                "title": title,
                "permission": [{ "permission": "*", "pattern": "*", "action": "ask" }],
            }),
        )
        .await
    }

    async fn create_native_session_titled(
        &self,
        endpoint: &ChatEndpoint,
        title: &str,
    ) -> Result<String, SpiritError> {
        self.create_native_session_with(endpoint, json!({ "title": title }))
            .await
    }

    async fn create_native_session_with(
        &self,
        endpoint: &ChatEndpoint,
        request: Value,
    ) -> Result<String, SpiritError> {
        let body = serde_json::to_vec(&request).map_err(|_| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                "the setup session request could not be encoded",
            )
        })?;
        let response = self
            .request(
                "POST",
                endpoint.clone(),
                "/session".to_owned(),
                Some(body),
                SESSION_TIMEOUT,
            )
            .await?;
        ensure_success(&response)?;
        let Ok(document) = serde_json::from_slice::<Value>(&response.body) else {
            return Err(engine_request_error(
                "the local engine returned an unreadable session",
            ));
        };
        document
            .get("id")
            .or_else(|| document.get("data").and_then(|data| data.get("id")))
            .and_then(Value::as_str)
            .filter(|id| safe_native_id(id).is_ok())
            .map(str::to_owned)
            .ok_or_else(|| {
                engine_request_error("the local engine did not return a usable session id")
            })
    }

    async fn get_native_session(
        &self,
        endpoint: &ChatEndpoint,
        native: &str,
    ) -> Result<(), SpiritError> {
        let path = format!("/session/{}", safe_native_id(native)?);
        let response = self
            .request("GET", endpoint.clone(), path, None, SESSION_TIMEOUT)
            .await?;
        if response.status == 404 {
            return Err(session_lost_error());
        }
        ensure_success(&response)
    }

    /// The live native log merged with the home mirror (ss-240): when the live log is
    /// shorter than the mirrored history, the mirrored turns render first and live events
    /// continue them. A turn present in both appears once.
    async fn history_messages(
        &self,
        body: &[u8],
        stackspirit_session_id: Option<&str>,
    ) -> Vec<ChatMessage> {
        self.history_with_unseen(body, stackspirit_session_id)
            .await
            .0
    }

    /// Like [`history_messages`](Self::history_messages), also returning the mirrored turns
    /// the live native log does not hold (oldest first).
    async fn history_with_unseen(
        &self,
        body: &[u8],
        stackspirit_session_id: Option<&str>,
    ) -> (Vec<ChatMessage>, Vec<ChatMessage>) {
        let now = self.clock.now();
        let live = parse_log(body, now);
        let Some(id) = stackspirit_session_id else {
            return (live, Vec::new());
        };
        let mirrored = self.resolver.mirrored_history(id).await;
        merge_mirrored_split(live, &mirrored)
    }

    async fn read_log(
        &self,
        endpoint: &ChatEndpoint,
        native: &str,
    ) -> Result<Vec<u8>, SpiritError> {
        let path = format!("/session/{}/message", safe_native_id(native)?);
        let response = self
            .request("GET", endpoint.clone(), path, None, SESSION_TIMEOUT)
            .await?;
        if response.status == 404 {
            return Err(session_lost_error());
        }
        ensure_success(&response)?;
        Ok(if endpoint.api_prefix {
            unwrap_data_envelope(response.body)
        } else {
            response.body
        })
    }

    /// Reads `GET /session` and returns the most recently updated top-level, non-archived
    /// session id. Any failure or an empty list is `None`; no detail is surfaced.
    async fn discover_latest_native_session(&self, endpoint: &ChatEndpoint) -> Option<String> {
        let response = self
            .request(
                "GET",
                endpoint.clone(),
                "/session".to_owned(),
                None,
                SESSION_TIMEOUT,
            )
            .await
            .ok()?;
        if !(200..300).contains(&response.status) {
            return None;
        }
        let document = serde_json::from_slice::<Value>(&response.body).ok()?;
        let list = match &document {
            Value::Array(items) => items,
            Value::Object(map) => ["data", "sessions", "items"]
                .iter()
                .find_map(|key| map.get(*key).and_then(Value::as_array))?,
            _ => return None,
        };
        let mut best: Option<(i64, String)> = None;
        for entry in list {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            if safe_native_id(id).is_err() {
                continue;
            }
            let time = entry.get("time");
            if time
                .and_then(|time| time.get("archived"))
                .is_some_and(|value| !value.is_null())
            {
                continue;
            }
            if ["parentID", "parentId", "parent_id"]
                .iter()
                .any(|key| entry.get(*key).is_some_and(|value| !value.is_null()))
            {
                continue;
            }
            let updated = time
                .and_then(|time| time.get("updated").or_else(|| time.get("created")))
                .and_then(Value::as_i64)
                .unwrap_or(i64::MIN);
            if best.as_ref().is_none_or(|(current, _)| updated > *current) {
                best = Some((updated, id.to_owned()));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Detects an OpenCode 2.x host: its HTML shell answers `/session`, while real JSON is
    /// served under `/api/session`. Any doubt keeps the unprefixed 1.x paths.
    async fn detect_api_prefix(&self, endpoint: &ChatEndpoint) -> bool {
        let is_json = |response: &ChatResponse| {
            (200..300).contains(&response.status)
                && serde_json::from_slice::<Value>(&response.body).is_ok()
        };
        let plain = self
            .request(
                "GET",
                endpoint.clone(),
                "/session".to_owned(),
                None,
                SESSION_TIMEOUT,
            )
            .await;
        // The 2.x signal is a 2xx non-JSON (HTML) answer on `/session`; JSON or any error
        // means a 1.x host.
        let html_shell = plain.as_ref().is_ok_and(|response| {
            (200..300).contains(&response.status)
                && serde_json::from_slice::<Value>(&response.body).is_err()
        });
        if !html_shell {
            return false;
        }
        self.request(
            "GET",
            endpoint.clone(),
            "/api/session".to_owned(),
            None,
            SESSION_TIMEOUT,
        )
        .await
        .as_ref()
        .is_ok_and(is_json)
    }

    async fn abort(&self, endpoint: &ChatEndpoint, native: &str) -> Result<bool, SpiritError> {
        let path = format!("/session/{}/abort", safe_native_id(native)?);
        for attempt in 0..2 {
            let result = self
                .request(
                    "POST",
                    endpoint.clone(),
                    path.clone(),
                    Some(Vec::new()),
                    ABORT_TIMEOUT,
                )
                .await;
            match result {
                Ok(response) if (200..300).contains(&response.status) => return Ok(true),
                Ok(response) if matches!(response.status, 404 | 405) => return Ok(false),
                Ok(response) => return Err(map_http_status(response.status)),
                Err(_) if attempt == 0 => continue,
                Err(error) => return Err(error),
            }
        }
        Err(engine_request_error(
            "the local engine did not answer the abort request",
        ))
    }

    async fn remove_session(&self, session: &ChatSessionId) {
        self.state.lock().await.sessions.remove(session);
    }

    /// Flips a session read-only after the writer watcher reports a terminal loss.
    ///
    /// A running turn is fenced: its late response cannot append text, the composer is
    /// read-only, and the authoritative home log is re-read to backfill what actually
    /// happened. The new owner is named from display-only fields.
    async fn on_writer_lost(self: Arc<Self>, session: ChatSessionId) {
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(&session) else {
                return;
            };
            let Some(writer) = record.writer.as_ref().map(Arc::clone) else {
                return;
            };
            let writer_view = writer.view();
            if writer_view.state != ChatWriterState::Lost {
                return;
            }
            let running =
                record.state == ChatSessionState::Streaming || record.active_turn.is_some();
            record.access = ChatAccess::ReadOnly;
            record.ownership = writer.observed_ownership();
            if running {
                record.state = ChatSessionState::Ready;
                record.active_turn = None;
                record.turn_completed = true;
                // Ignore SSE frames from the abandoned turn until the next explicit
                // attach or takeover re-reads the log and clears this flag.
                record.turn_cancelled = true;
                record.retry = None;
                record.pending_permissions.clear();
                record.turn_seq = record.turn_seq.saturating_add(1);
                record.last_event_at = Some(now);
            }
            self.view_for(&session, record)
        };
        self.clone().emit_session(view).await;
        // The home log is authoritative: a drained or late final message must come from
        // here, never from the abandoned background response.
        self.clone().reload_log(&session, false).await;
    }

    /// Fences one in-flight turn whose writer lease is no longer held.
    ///
    /// The background POST's late body is dropped, the optimistic turn is closed without
    /// appending its answer, and the native log is re-read from the home endpoint.
    async fn fence_lost_turn(
        self: Arc<Self>,
        session: &ChatSessionId,
        native: &str,
        turn_seq: u64,
    ) {
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native || record.turn_seq != turn_seq {
                return;
            }
            let Some(writer) = record.writer.as_ref().map(Arc::clone) else {
                return;
            };
            if writer.view().state == ChatWriterState::Held {
                return;
            }
            if record.active_turn.is_none() && record.state != ChatSessionState::Streaming {
                return;
            }
            record.state = ChatSessionState::Ready;
            record.active_turn = None;
            record.turn_completed = true;
            record.turn_cancelled = true;
            record.retry = None;
            record.pending_permissions.clear();
            record.turn_seq = record.turn_seq.saturating_add(1);
            record.access = ChatAccess::ReadOnly;
            record.ownership = writer.observed_ownership();
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        self.clone().emit_session(view).await;
        self.clone().reload_log(session, false).await;
    }

    /// Re-resolves a held writer after an SSE disconnect (an engine restart or new port).
    ///
    /// Only sessions currently attached to the failed port are touched. A still-owned
    /// grant keeps its lease and updates the loopback URL/auth; a replaced or
    /// unverifiable one goes through the same lost path as the watcher.
    async fn refresh_writer_endpoint(self: Arc<Self>, port: u16) -> Option<ChatEndpoint> {
        let sessions: Vec<(ChatSessionId, Arc<ChatWriter>, ChatEndpoint)> = {
            let state = self.state.lock().await;
            state
                .sessions
                .iter()
                .filter(|(session, record)| !session.is_bundled() && !record.engine_backed)
                .filter_map(|(session, record)| {
                    let endpoint = record.endpoint.as_ref()?;
                    if endpoint.port != port {
                        return None;
                    }
                    let writer = record.writer.as_ref()?;
                    Some((session.clone(), Arc::clone(writer), endpoint.clone()))
                })
                .collect()
        };
        let mut refreshed = None;
        for (session, writer, current) in sessions {
            let view = writer.probe().await;
            if view.state == ChatWriterState::Lost {
                self.clone().on_writer_lost(session).await;
                continue;
            }
            if view.state != ChatWriterState::Held {
                continue;
            }
            let Some(resolved) = writer.endpoint_snapshot() else {
                continue;
            };
            let Ok(mut effective) = self.orchestrator_endpoint(resolved) else {
                continue;
            };
            effective.api_prefix = current.api_prefix;
            {
                let mut state = self.state.lock().await;
                if let Some(record) = state.sessions.get_mut(&session) {
                    record.endpoint = Some(effective.clone());
                }
            }
            refreshed = Some(effective);
        }
        refreshed
    }

    fn project_and_publish_locked(
        &self,
        state: &mut ProviderState,
        event: &ChatEvent,
    ) -> Option<ChatSessionId> {
        let target = event.session().clone();
        let now = self.clock.now();
        let mut backfill = false;
        for (session, record) in &mut state.sessions {
            if *session == target {
                if record.applier.apply(event, now) == ApplyOutcome::Backfill {
                    backfill = true;
                }
            } else {
                record.applier.observe_revision(event.revision());
            }
        }
        let _ = self.bus.publish(event.clone());
        if backfill { Some(target) } else { None }
    }

    async fn emit_session(self: Arc<Self>, view: ChatSessionView) -> ChatSessionView {
        let mut state = self.state.lock().await;
        // The turn lifecycle drives the stored activity: a streaming turn is `working`, a
        // permission or limit wait is `waiting`, everything else is `idle`.
        if let Some(record) = state.sessions.get_mut(&view.session) {
            let activity = ChatActivity::of_view(&view);
            if record.last_activity != activity {
                record.last_activity = activity;
                if let Some(writer) = record.writer.as_ref() {
                    writer.set_activity(activity);
                }
            }
        }
        let event = self.bus.session(view.clone());
        let backfill = self.project_and_publish_locked(&mut state, &event);
        drop(state);
        if let Some(session) = backfill {
            schedule_reload(&self, session);
        }
        view
    }

    async fn emit_with(self: Arc<Self>, build: impl FnOnce(&ChatEventBus) -> ChatEvent + Send) {
        let mut state = self.state.lock().await;
        let event = build(&self.bus);
        let backfill = self.project_and_publish_locked(&mut state, &event);
        drop(state);
        if let Some(session) = backfill {
            schedule_reload(&self, session);
        }
    }

    async fn emit_message(self: Arc<Self>, session: &ChatSessionId, message: ChatMessage) {
        let session = session.clone();
        self.emit_with(move |events| events.message(session, message))
            .await;
    }

    async fn emit_delta(
        self: Arc<Self>,
        session: &ChatSessionId,
        message_id: &str,
        part_id: Option<String>,
        text: &str,
    ) {
        let session = session.clone();
        let message_id = message_id.to_owned();
        let text = text.to_owned();
        self.emit_with(move |events| events.delta(session, message_id, part_id, text))
            .await;
    }

    async fn emit_done(
        self: Arc<Self>,
        session: &ChatSessionId,
        message_id: &str,
        truncated: bool,
    ) {
        let session = session.clone();
        let message_id = message_id.to_owned();
        let compact_session = session.clone();
        self.clone()
            .emit_with(move |events| events.done(session, message_id, truncated))
            .await;
        self.auto_compact_after_turn(&compact_session).await;
    }

    /// When the finished turn called the `session_compact` MCP tool, compacts the live native
    /// context once per tool call. This only calls OpenCode's compact route: it never sends a
    /// prompt, never touches the surface lease and never re-runs the StackSpirit capsule fold.
    /// A failure is ignored; the claim is already recorded, so it is not retried in a loop.
    async fn auto_compact_after_turn(self: Arc<Self>, session: &ChatSessionId) {
        {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            let Some(call) = session_compact_call(record.applier.messages()) else {
                return;
            };
            if record.last_auto_compact.as_deref() == Some(call.as_str()) {
                return;
            }
            record.last_auto_compact = Some(call);
        }
        let provider = LocalChatProvider { inner: self };
        let _ = provider.compact_with(session, false).await;
    }

    async fn fail_session(self: Arc<Self>, session: &ChatSessionId, error: SpiritError) {
        let now = self.clock.now();
        let view = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.state == ChatSessionState::Stopped {
                return;
            }
            record.state = ChatSessionState::Error;
            record.error = Some(error.clone());
            record.active_turn = None;
            record.turn_completed = true;
            record.retry = None;
            record.pending_permissions.clear();
            record.last_event_at = Some(now);
            self.view_for(session, record)
        };
        let session_for_error = session.clone();
        self.clone()
            .emit_with(move |events| events.error(session_for_error, error))
            .await;
        self.emit_session(view).await;
    }

    async fn reload_session(self: Arc<Self>, session: &ChatSessionId) {
        self.reload_log(session, true).await;
    }

    /// Reloads the native log and emits changed messages. A quiet reload (tool
    /// activity) ignores a transient read failure instead of failing the session.
    async fn reload_log(self: Arc<Self>, session: &ChatSessionId, fail_on_error: bool) {
        let (endpoint, native, stackspirit_session_id, streaming) = {
            let state = self.state.lock().await;
            let Some(record) = state.sessions.get(session) else {
                return;
            };
            if record.state == ChatSessionState::Stopped {
                return;
            }
            let Some(endpoint) = record.endpoint.clone() else {
                return;
            };
            (
                endpoint,
                record.native_session_id.clone(),
                record.stackspirit_session_id.clone(),
                record.state == ChatSessionState::Streaming,
            )
        };
        let body = match self.read_log(&endpoint, &native).await {
            Ok(body) => body,
            Err(error) => {
                if endpoint.setup && self.engine_moved_from(endpoint.port).await {
                    // The bundled engine restarted on another port; rebind instead of
                    // failing the session on the dead one.
                    tokio::spawn(self.clone().rebind_engine_sessions());
                } else if fail_on_error {
                    self.fail_session(session, error).await;
                }
                return;
            }
        };
        // While a turn is actively streaming on this surface, read only the live native
        // log instead of re-fetching the 200-event Home tail on every poll tick; that
        // keeps historical mirrored turns from being re-emitted mid-turn and avoids
        // unnecessary agent traffic.
        let (messages, emit_candidates) = if streaming {
            let live = parse_log(&body, self.clock.now());
            (None, live)
        } else {
            let merged = self
                .history_messages(&body, stackspirit_session_id.as_deref())
                .await;
            (Some(merged), Vec::new())
        };
        let mut usage = self.usage_from_log(&body, session.is_bundled());
        let live_usage = if streaming {
            None
        } else {
            usage
                .clone()
                .filter(|usage| usage.context_tokens_used.is_some())
        };
        // No live context reading yet (fresh attach, or just compacted): seed from the DB.
        if !streaming
            && usage
                .as_ref()
                .is_none_or(|usage| usage.context_tokens_used.is_none())
            && let (Some(sink), Some(id)) =
                (self.telemetry.as_ref(), stackspirit_session_id.as_deref())
            && let Some(stored) = sink.read(id).await
        {
            usage = seed_usage_from_telemetry(usage, &stored);
        }
        let previous_usage = {
            let state = self.state.lock().await;
            state
                .sessions
                .get(session)
                .and_then(|record| record.usage.clone())
        };
        let changed = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native {
                return;
            }
            record.usage = usage.clone();
            let old = record.applier.messages().to_vec();
            if let Some(full) = messages {
                record.applier.replace_log(full.clone());
                record.applier.observe_revision(self.bus.revision());
                record.mapper.reset_from_messages(record.applier.messages());
                changed_messages(&old, &full)
            } else {
                // Keep any previously loaded mirrored turns in applier state while
                // updating from the live native log, and only emit live-log changes.
                let mut combined: Vec<ChatMessage> = old
                    .iter()
                    .filter(|message| message.id.starts_with("mirror_"))
                    .cloned()
                    .collect();
                combined.extend(emit_candidates.iter().cloned());
                combined.sort_by_key(|message| message.created_at);
                record.applier.replace_log(combined);
                record.applier.observe_revision(self.bus.revision());
                record.mapper.reset_from_messages(record.applier.messages());
                changed_messages(&old, &emit_candidates)
            }
        };
        for message in changed {
            self.clone().emit_message(session, message).await;
        }
        // Best-effort DB push of a fresh live reading; never blocks the UI or a lease.
        if let (Some(live), Some(sink), Some(id)) =
            (live_usage, self.telemetry.clone(), stackspirit_session_id)
        {
            let unchanged = previous_usage.as_ref().is_some_and(|old| {
                old.context_tokens_used == live.context_tokens_used && old.cost_usd == live.cost_usd
            });
            if !unchanged {
                let telemetry = telemetry_from_usage(&live);
                tokio::spawn(async move {
                    sink.push(&id, &telemetry).await;
                });
            }
        }
    }

    async fn handle_frame(self: Arc<Self>, frame: SseFrame, port: u16, setup: bool) {
        let event = parse_engine_event(&frame);
        let Some(native) = event.session_id().map(str::to_owned) else {
            return;
        };
        // A lease lost mid-turn is terminal for that turn: drop this frame and fence
        // once, then reload the authoritative home log.
        let fence = {
            let mut state = self.state.lock().await;
            state
                .sessions
                .iter_mut()
                .find(|(session, record)| {
                    record.native_session_id == native
                        && if setup {
                            session.is_bundled() || record.engine_backed
                        } else {
                            record
                                .endpoint
                                .as_ref()
                                .is_some_and(|endpoint| endpoint.port == port)
                        }
                })
                .and_then(|(session, record)| {
                    let lost = !setup
                        && record
                            .writer
                            .as_ref()
                            .is_some_and(|writer| writer.view().state != ChatWriterState::Held);
                    let running =
                        record.state == ChatSessionState::Streaming || record.active_turn.is_some();
                    (lost && running).then(|| (session.clone(), record.turn_seq))
                })
        };
        if let Some((session, turn_seq)) = fence {
            self.clone()
                .fence_lost_turn(&session, &native, turn_seq)
                .await;
            return;
        }
        let now = self.clock.now();
        let (session, mapped) = {
            let mut state = self.state.lock().await;
            let Some(session) = state
                .sessions
                .iter()
                .find(|(session, record)| {
                    record.native_session_id == native
                        && if setup {
                            session.is_bundled() || record.engine_backed
                        } else {
                            record
                                .endpoint
                                .as_ref()
                                .is_some_and(|endpoint| endpoint.port == port)
                        }
                })
                .map(|(session, _)| session.clone())
            else {
                return;
            };
            let Some(record) = state.sessions.get_mut(&session) else {
                return;
            };
            if matches!(
                record.state,
                ChatSessionState::Stopped | ChatSessionState::Error
            ) {
                return;
            }
            // Stop already returned the ready view; a late frame from the aborted turn
            // must not re-open the retry, add text or bring back a permission card.
            if record.turn_cancelled {
                return;
            }
            record.last_event_at = Some(now);
            let mapped = record.mapper.map(&event, now);
            (session, mapped)
        };
        match mapped {
            Mapped::None => {}
            Mapped::Retry(retry) => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    record.retry = Some(retry);
                    record.state = ChatSessionState::Streaming;
                    record.error = None;
                    record.last_event_at = Some(now);
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
            Mapped::RetryCleared => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    if record.retry.take().is_none() {
                        return;
                    }
                    record.error = None;
                    record.last_event_at = Some(now);
                    if record.active_turn.is_none() && record.state == ChatSessionState::Streaming {
                        record.state = ChatSessionState::Ready;
                    }
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
            Mapped::Busy => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    let cleared = record.retry.take().is_some();
                    let started = record.state == ChatSessionState::Ready;
                    if !cleared && !started {
                        return;
                    }
                    if started {
                        record.state = ChatSessionState::Streaming;
                    }
                    record.error = None;
                    record.last_event_at = Some(now);
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
            Mapped::ModelSelected(model) => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    if record.observed_model.as_ref() == Some(&model) {
                        return;
                    }
                    record.observed_model = Some(model);
                    record.last_event_at = Some(now);
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
            Mapped::TurnFailed {
                message,
                status,
                ends_turn,
            } => match message {
                Some(message) => {
                    let id = message.id.clone();
                    self.clone().emit_message(&session, message).await;
                    if ends_turn {
                        self.handle_idle(&session, &id, false).await;
                    }
                }
                None => {
                    self.fail_session(&session, map_provider_error(status))
                        .await;
                }
            },
            Mapped::Message(message) => self.emit_message(&session, message).await,
            Mapped::Delta {
                message_id,
                part_id,
                text,
            } => self.emit_delta(&session, &message_id, part_id, &text).await,
            Mapped::Done {
                message_id,
                truncated,
            } => self.handle_idle(&session, &message_id, truncated).await,
            Mapped::Error { status } => {
                self.fail_session(&session, map_provider_error(status))
                    .await;
            }
            Mapped::PermissionSync => {
                self.clone().sync_permissions(&session).await;
            }
            Mapped::ToolActivity => {
                let queue = {
                    let mut state = self.state.lock().await;
                    state.sessions.get_mut(&session).is_some_and(|record| {
                        let queue = !record.tool_refresh_queued;
                        record.tool_refresh_queued = true;
                        queue
                    })
                };
                if queue {
                    schedule_tool_refresh(&self, session);
                }
            }
            Mapped::PermissionAsked(prompt) => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    if record
                        .pending_permissions
                        .iter()
                        .any(|existing| existing.id == prompt.id)
                    {
                        return;
                    }
                    record.pending_permissions.push(prompt);
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
            Mapped::PermissionReplied { id } => {
                let view = {
                    let mut state = self.state.lock().await;
                    let Some(record) = state.sessions.get_mut(&session) else {
                        return;
                    };
                    let before = record.pending_permissions.len();
                    record.pending_permissions.retain(|prompt| prompt.id != id);
                    if record.pending_permissions.len() == before {
                        return;
                    }
                    self.view_for(&session, record)
                };
                self.emit_session(view).await;
            }
        }
    }

    async fn handle_idle(
        self: Arc<Self>,
        session: &ChatSessionId,
        message_id: &str,
        truncated: bool,
    ) {
        self.clone().reload_session(session).await;
        let now = self.clock.now();
        let (view, done) = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if matches!(
                record.state,
                ChatSessionState::Stopped | ChatSessionState::Error
            ) {
                return;
            }
            let done_id = if message_id.is_empty() {
                record
                    .applier
                    .messages()
                    .iter()
                    .rev()
                    .find(|message| message.role == ChatRole::Assistant)
                    .map(|message| message.id.clone())
                    .unwrap_or_default()
            } else {
                message_id.to_owned()
            };
            record.state = ChatSessionState::Ready;
            record.error = None;
            record.active_turn = None;
            record.turn_completed = true;
            record.turn_cancelled = false;
            record.retry = None;
            // A finished turn cannot still be waiting on a permission; clearing here
            // also removes a card whose `permission.replied` frame was missed.
            record.pending_permissions.clear();
            record.last_event_at = Some(now);
            let truncated = truncated || record.applier.is_truncated(&done_id);
            (self.view_for(session, record), (done_id, truncated))
        };
        self.clone().emit_done(session, &done.0, done.1).await;
        self.emit_session(view).await;
    }

    fn pump_covers(
        session: &ChatSessionId,
        record: &SessionRecord,
        port: u16,
        setup: bool,
    ) -> bool {
        if setup {
            session.is_bundled() || record.engine_backed
        } else {
            record
                .endpoint
                .as_ref()
                .is_some_and(|endpoint| endpoint.port == port)
        }
    }

    async fn mark_reconnecting(self: Arc<Self>, port: u16, setup: bool) {
        let now = self.clock.now();
        let views = {
            let mut state = self.state.lock().await;
            let mut views = Vec::new();
            for (session, record) in &mut state.sessions {
                if record.attached
                    && Self::pump_covers(session, record, port, setup)
                    && matches!(
                        record.state,
                        ChatSessionState::Ready | ChatSessionState::Streaming
                    )
                {
                    record.state = ChatSessionState::Connecting;
                    record.last_event_at = Some(now);
                    views.push(self.view_for(session, record));
                }
            }
            views
        };
        for view in views {
            self.clone().emit_session(view).await;
        }
    }

    async fn on_sse_connected(self: Arc<Self>, port: u16, setup: bool) {
        if setup {
            // The bundled engine may have restarted on a new port. Keep the setup
            // record's endpoint aligned with the live pump before matching frames.
            let mut state = self.state.lock().await;
            for (session, record) in &mut state.sessions {
                if session.is_bundled() || record.engine_backed {
                    let api_prefix = record.endpoint.as_ref().is_some_and(|e| e.api_prefix);
                    let mut endpoint = self.engine_endpoint(session, port);
                    endpoint.api_prefix = api_prefix;
                    record.endpoint = Some(endpoint);
                }
            }
        }
        let sessions = {
            let state = self.state.lock().await;
            state
                .sessions
                .iter()
                .filter(|(session, record)| Self::pump_covers(session, record, port, setup))
                .map(|(session, _)| session.clone())
                .collect::<Vec<_>>()
        };
        for session in &sessions {
            self.clone().reload_session(session).await;
            // A request raised while the stream was down still has to become visible.
            self.clone().sync_permissions(session).await;
        }
        let now = self.clock.now();
        let views = {
            let mut state = self.state.lock().await;
            let mut views = Vec::new();
            for (session, record) in &mut state.sessions {
                if record.attached
                    && Self::pump_covers(session, record, port, setup)
                    && !matches!(
                        record.state,
                        ChatSessionState::Idle
                            | ChatSessionState::Stopped
                            | ChatSessionState::Error
                    )
                {
                    record.state = if record.retry.is_some() || record.active_turn.is_some() {
                        ChatSessionState::Streaming
                    } else {
                        ChatSessionState::Ready
                    };
                    record.error = None;
                    record.last_event_at = Some(now);
                    views.push(self.view_for(session, record));
                }
            }
            views
        };
        for view in views {
            self.clone().emit_session(view).await;
        }
        // The status route is authoritative for a retry that began while the stream
        // was down; run it after the reconnect state reset so a retry wins.
        for session in &sessions {
            self.clone().sync_status(session).await;
        }
    }

    async fn stream_lost(self: Arc<Self>, port: u16, setup: bool) {
        let error = stream_lost_error();
        let now = self.clock.now();
        let views = {
            let mut state = self.state.lock().await;
            let mut views = Vec::new();
            for (session, record) in &mut state.sessions {
                if record.attached
                    && Self::pump_covers(session, record, port, setup)
                    && matches!(
                        record.state,
                        ChatSessionState::Connecting
                            | ChatSessionState::Streaming
                            | ChatSessionState::Ready
                    )
                {
                    record.state = ChatSessionState::Error;
                    record.error = Some(error.clone());
                    record.active_turn = None;
                    record.turn_completed = true;
                    record.retry = None;
                    record.last_event_at = Some(now);
                    views.push(self.view_for(session, record));
                }
            }
            views
        };
        for view in views {
            let session = view.session.clone();
            let error = error.clone();
            self.clone()
                .emit_with(move |events| events.error(session, error))
                .await;
            self.clone().emit_session(view).await;
        }
    }
}

type BoxedTask = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>;

fn schedule_reload(inner: &Arc<Inner>, session: ChatSessionId) {
    let inner = Arc::clone(inner);
    let future: BoxedTask = Box::pin(async move {
        inner.reload_session(&session).await;
    });
    tokio::spawn(future);
}

fn schedule_tool_refresh(inner: &Arc<Inner>, session: ChatSessionId) {
    let inner = Arc::clone(inner);
    let future: BoxedTask = Box::pin(async move {
        {
            let mut state = inner.state.lock().await;
            if let Some(record) = state.sessions.get_mut(&session) {
                record.tool_refresh_queued = false;
            }
        }
        inner.reload_log(&session, false).await;
    });
    tokio::spawn(future);
}

/// Installs the core-side loss callback on a writer manager.
///
/// The listener holds only a weak provider reference, so dropping the chat provider ends
/// the callback just as it ends the watcher. It never receives lease identity.
fn install_writer_listener(writer: &Arc<ChatWriter>, inner: Weak<Inner>, session: &ChatSessionId) {
    let session = session.clone();
    writer.set_view_listener(Arc::new(move |view| {
        if view.state != ChatWriterState::Lost {
            return;
        }
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let session = session.clone();
        tokio::spawn(async move {
            inner.on_writer_lost(session).await;
        });
    }));
}

fn spawn_turn(
    inner: Arc<Inner>,
    endpoint: ChatEndpoint,
    native: String,
    session: ChatSessionId,
    body: Vec<u8>,
    turn_seq: u64,
    handoff: Option<String>,
) {
    tokio::spawn(async move {
        // OpenCode 2.x serves a turn on `POST /api/session/:id/prompt` with `{text}`; the
        // 1.x `/message` route is gone there. The prefix itself is applied by `request`.
        let prompt_route = endpoint.api_prefix;
        let (path, body) = match safe_native_id(&native) {
            Ok(path) if prompt_route => (
                format!("/session/{path}/prompt"),
                prompt_body_from_message(&body, handoff.as_deref()),
            ),
            Ok(path) => (format!("/session/{path}/message"), body),
            Err(error) => {
                inner.fail_session(&session, error).await;
                return;
            }
        };
        let usage_endpoint = endpoint.clone();
        let acked = Arc::new(AtomicBool::new(false));
        tokio::spawn(watch_active_turn(
            Arc::downgrade(&inner),
            session.clone(),
            turn_seq,
            prompt_route,
            Arc::clone(&acked),
        ));
        let mut result = inner
            .request(
                "POST",
                endpoint.clone(),
                path.clone(),
                Some(body.clone()),
                TURN_CAP,
            )
            .await;
        // A 404 on the message route is only "session lost" when the session itself is
        // gone. When the lookup still answers, the 404 came from the model/variant
        // selection: retry once on the session default, else a typed model error.
        if matches!(&result, Ok(response) if response.status == 404) {
            if prompt_route {
                // The prompt body carries no model or variant, so a 404 here is not a
                // model problem: it is a lost session or an engine without the route.
                let lookup = inner.get_native_session(&endpoint, &native).await;
                result = match lookup {
                    Ok(()) => Err(engine_request_error(
                        "the engine does not accept prompts on this route",
                    )),
                    Err(error) => Err(error),
                };
            } else {
                let lookup = inner.get_native_session(&endpoint, &native).await;
                if lookup.is_ok() {
                    let retry = inner
                        .request(
                            "POST",
                            endpoint,
                            path,
                            Some(without_selection(&body)),
                            TURN_CAP,
                        )
                        .await;
                    result = match retry {
                        Ok(response) if response.status == 404 => Err(model_unavailable_error()),
                        other => other,
                    };
                }
            }
        }
        if prompt_route && matches!(&result, Ok(response) if (200..300).contains(&response.status))
        {
            acked.store(true, Ordering::SeqCst);
        }
        inner
            .finish_turn(&session, &native, &usage_endpoint, turn_seq, result)
            .await;
    });
}

/// Poll cadence of the active-turn fallback watcher.
const TURN_WATCH_INTERVAL: Duration = Duration::from_millis(600);
/// How long the live stream may stay silent before the watcher polls the log.
const TURN_WATCH_SILENCE: Duration = Duration::from_millis(1000);

/// Follows one dispatched turn while the live stream is unsupported or silent.
///
/// It exits as soon as the session leaves `Streaming` or the turn sequence moves on, so
/// a healthy stream costs nothing but the sleep ticks. On OpenCode 2.x the prompt POST
/// is only an acknowledgement; once it is acked and the log shows an assistant reply
/// with the engine idle (or the log stable when the engine cannot say), the watcher
/// completes the turn exactly like a stream `session.idle` would.
async fn watch_active_turn(
    inner: Weak<Inner>,
    session: ChatSessionId,
    turn_seq: u64,
    v2: bool,
    acked: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let mut stable = 0_u32;
    let mut last_signature: Option<String> = None;
    loop {
        tokio::time::sleep(TURN_WATCH_INTERVAL).await;
        let Some(provider) = inner.upgrade() else {
            return;
        };
        {
            let state = provider.state.lock().await;
            let live = state.sessions.get(&session).is_some_and(|record| {
                record.turn_seq == turn_seq && record.state == ChatSessionState::Streaming
            });
            if !live {
                return;
            }
        }
        let frame_at = *provider
            .sse_frame_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let last = frame_at.map_or(started, |at| at.max(started));
        let silent =
            provider.sse_unsupported.load(Ordering::SeqCst) || last.elapsed() >= TURN_WATCH_SILENCE;
        if !silent {
            continue;
        }
        provider.clone().reload_log(&session, false).await;
        if !v2 || !acked.load(Ordering::SeqCst) {
            continue;
        }
        let busy = provider.clone().poll_busy(&session).await;
        let (reply, signature) = {
            let state = provider.state.lock().await;
            let Some(record) = state.sessions.get(&session) else {
                return;
            };
            let messages = record.applier.messages();
            let tail = messages
                .iter()
                .rposition(|message| message.role == ChatRole::User)
                .map_or(0, |index| index + 1);
            let reply = messages[tail..]
                .iter()
                .rev()
                .find(|message| message.role == ChatRole::Assistant)
                .map(|message| message.id.clone());
            let signature = messages
                .iter()
                .map(|message| format!("{}:{}", message.id, message.joined_text().len()))
                .collect::<Vec<_>>()
                .join("|");
            (reply, signature)
        };
        if last_signature.as_deref() == Some(signature.as_str()) {
            stable += 1;
        } else {
            stable = 0;
            last_signature = Some(signature);
        }
        let idle = match busy {
            Some(busy) => !busy,
            None => stable >= 2,
        };
        if let (Some(reply), true) = (reply, idle) {
            provider
                .complete_polled_turn(&session, turn_seq, &reply)
                .await;
            return;
        }
    }
}

impl Inner {
    /// Reads `GET /api/session/active`. `None` when the engine cannot say.
    async fn poll_busy(self: Arc<Self>, session: &ChatSessionId) -> Option<bool> {
        let (endpoint, native) = {
            let state = self.state.lock().await;
            let record = state.sessions.get(session)?;
            (record.endpoint.clone()?, record.native_session_id.clone())
        };
        let response = self
            .request(
                "GET",
                endpoint,
                "/session/active".to_owned(),
                None,
                SESSION_TIMEOUT,
            )
            .await
            .ok()?;
        if !(200..300).contains(&response.status) {
            return None;
        }
        let document = serde_json::from_slice::<Value>(&response.body).ok()?;
        let active = document.get("data")?.as_object()?;
        Some(active.contains_key(&native))
    }

    /// Ends a turn the watcher saw finish: the same `Done` + `Ready` a stream idle gives.
    async fn complete_polled_turn(
        self: Arc<Self>,
        session: &ChatSessionId,
        turn_seq: u64,
        message_id: &str,
    ) {
        let now = self.clock.now();
        let (view, done) = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.turn_seq != turn_seq || record.state != ChatSessionState::Streaming {
                return;
            }
            let done = record.active_turn.take().is_some();
            record.state = ChatSessionState::Ready;
            record.error = None;
            record.retry = None;
            record.turn_completed = true;
            record.turn_cancelled = false;
            record.pending_permissions.clear();
            record.last_event_at = Some(now);
            (self.view_for(session, record), done)
        };
        if done {
            self.clone().emit_done(session, message_id, false).await;
        }
        self.emit_session(view).await;
    }
}

impl Inner {
    async fn finish_turn(
        self: Arc<Self>,
        session: &ChatSessionId,
        native: &str,
        endpoint: &ChatEndpoint,
        turn_seq: u64,
        result: Result<ChatResponse, SpiritError>,
    ) {
        // Stop (or a new send) invalidates this background POST before it can write a
        // late assistant message or move the session out of its ready view.
        {
            let state = self.state.lock().await;
            if state
                .sessions
                .get(session)
                .is_none_or(|record| record.turn_seq != turn_seq)
            {
                return;
            }
        }
        // The watcher may have seen a replaced lease while this POST was in flight. The
        // response is late for a grant this app no longer holds: fence it and re-read the
        // home log instead of appending a partial answer.
        let fenced = {
            let state = self.state.lock().await;
            state.sessions.get(session).is_some_and(|record| {
                record.turn_seq == turn_seq
                    && (record.active_turn.is_some() || record.state == ChatSessionState::Streaming)
                    && record
                        .writer
                        .as_ref()
                        .is_some_and(|writer| writer.view().state != ChatWriterState::Held)
            })
        };
        if fenced {
            self.clone()
                .fence_lost_turn(session, native, turn_seq)
                .await;
            return;
        }
        let now = self.clock.now();
        let succeeded = matches!(&result, Ok(response) if (200..300).contains(&response.status));
        // The log is authoritative for tokens and cost. The engine may report usage on
        // the message response, but the next log read carries the same metadata; a failed
        // read leaves the previous usage untouched instead of inventing a value.
        let usage = if succeeded {
            let bundled = session.is_bundled();
            self.read_log(endpoint, native)
                .await
                .ok()
                .and_then(|body| self.usage_from_log(&body, bundled))
        } else {
            None
        };
        let outcome = match result {
            Ok(response) if (200..300).contains(&response.status) => {
                let outcome = parse_assistant_response(&response.body, now);
                if endpoint.api_prefix && matches!(outcome, AssistantOutcome::Empty) {
                    // OpenCode 2.x acknowledges the prompt without the reply. The stream
                    // (or the active-turn watcher) delivers it and ends the turn; check
                    // the log once now so a fast turn shows up without waiting.
                    self.clone().reload_log(session, false).await;
                    self.clone().sync_status(session).await;
                    return;
                }
                outcome
            }
            Ok(response) => AssistantOutcome::Failed(map_http_status(response.status)),
            Err(error) => AssistantOutcome::Failed(error),
        };
        let (view, emits) = {
            let mut state = self.state.lock().await;
            let Some(record) = state.sessions.get_mut(session) else {
                return;
            };
            if record.native_session_id != native
                || record.turn_seq != turn_seq
                || matches!(
                    record.state,
                    ChatSessionState::Stopped | ChatSessionState::Error
                )
            {
                return;
            }
            let active = record.active_turn.take();
            if active.is_none() && !record.turn_completed {
                return;
            }
            if let Some(usage) = usage {
                record.usage = Some(usage);
            }
            let mut emits = Vec::new();
            match outcome {
                AssistantOutcome::Failed(error) => {
                    record.state = ChatSessionState::Error;
                    record.error = Some(error.clone());
                    record.turn_completed = true;
                    record.last_event_at = Some(now);
                    emits.push(TurnEmit::Error(error));
                }
                AssistantOutcome::Empty => {
                    if active.is_some() {
                        emits.push(TurnEmit::Done {
                            message_id: String::new(),
                            truncated: false,
                        });
                    }
                    record.state = ChatSessionState::Ready;
                    record.error = None;
                    record.turn_completed = true;
                    record.last_event_at = Some(now);
                }
                AssistantOutcome::Text {
                    id,
                    text,
                    created_at,
                    truncated,
                    tools,
                } => {
                    // A mid-turn log refresh can leave partial text behind, so the final
                    // response replaces the projection whenever text or tools differ.
                    let current = record.applier.message(&id);
                    let stale = current.is_none_or(|message| {
                        message.joined_text() != normalize_text(&text)
                            || (tools.is_some() && message.tools != tools)
                    });
                    if stale {
                        let mut message = ChatMessage::model(id.clone(), &text, created_at);
                        message.streaming = false;
                        message.tools = tools;
                        emits.push(TurnEmit::Message(message));
                    }
                    if active.is_some() {
                        let done_truncated = truncated || record.applier.is_truncated(&id);
                        emits.push(TurnEmit::Done {
                            message_id: id,
                            truncated: done_truncated,
                        });
                    }
                    record.state = ChatSessionState::Ready;
                    record.error = None;
                    record.turn_completed = true;
                    record.last_event_at = Some(now);
                }
            }
            record.active_turn = None;
            record.retry = None;
            record.turn_cancelled = false;
            record.pending_permissions.clear();
            (self.view_for(session, record), emits)
        };
        for emit in emits {
            match emit {
                TurnEmit::Message(message) => self.clone().emit_message(session, message).await,
                TurnEmit::Done {
                    message_id,
                    truncated,
                } => {
                    self.clone()
                        .emit_done(session, &message_id, truncated)
                        .await;
                }
                TurnEmit::Error(error) => {
                    let session_for_error = session.clone();
                    self.clone()
                        .emit_with(move |events| events.error(session_for_error, error))
                        .await;
                }
            }
        }
        self.emit_session(view).await;
    }
}

enum TurnEmit {
    Message(ChatMessage),
    Done { message_id: String, truncated: bool },
    Error(SpiritError),
}

fn ensure_pump(inner: &Arc<Inner>, endpoint: &ChatEndpoint) {
    if !inner.stream_support.is_supported() {
        return;
    }
    let port = endpoint.port;
    let setup = endpoint.setup;
    let mut pumps = inner
        .pumps
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pumps
        .get(&port)
        .and_then(|slot| slot.handle.as_ref())
        .is_some_and(|handle| !handle.is_finished())
    {
        return;
    }
    if setup {
        // The bundled engine has one live endpoint. A restart on a new port replaces
        // the old setup pump rather than leaving both streams alive.
        let stale: Vec<u16> = pumps
            .iter()
            .filter(|(pump_port, slot)| slot.setup && **pump_port != port)
            .map(|(pump_port, _)| *pump_port)
            .collect();
        for pump_port in stale {
            stop_pump(&mut pumps, pump_port);
        }
    } else {
        stop_pump(&mut pumps, port);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let weak = Arc::downgrade(inner);
    let handle = tokio::spawn(run_pump(weak, endpoint.clone(), setup, Arc::clone(&cancel)));
    pumps.insert(
        port,
        PumpSlot {
            setup,
            cancel: Some(cancel),
            handle: Some(handle),
        },
    );
}

fn stop_pump(pumps: &mut HashMap<u16, PumpSlot>, port: u16) {
    if let Some(mut old) = pumps.remove(&port) {
        if let Some(cancel) = old.cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = old.handle.take() {
            handle.abort();
        }
    }
}

async fn run_pump(
    inner: Weak<Inner>,
    endpoint: ChatEndpoint,
    setup: bool,
    cancel: Arc<AtomicBool>,
) {
    let port = endpoint.port;
    let mut attempts = 0_usize;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        let Some(provider) = inner.upgrade() else {
            return;
        };
        if attempts > 0 {
            provider.clone().mark_reconnecting(port, setup).await;
        }
        let mut unsupported = false;
        let (sender, mut receiver) = mpsc::channel(SSE_CAPACITY);
        let reader_endpoint = endpoint.clone();
        let reader_cancel = Arc::clone(&cancel);
        let reader = tokio::task::spawn_blocking(move || {
            read_sse(&reader_endpoint, sender, reader_cancel);
        });
        while let Some(signal) = receiver.recv().await {
            match signal {
                SseSignal::Connected => {
                    attempts = 0;
                    provider.sse_unsupported.store(false, Ordering::SeqCst);
                    provider.clone().on_sse_connected(port, setup).await;
                }
                SseSignal::Frame(frame) => {
                    *provider
                        .sse_frame_at
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
                    provider.clone().handle_frame(frame, port, setup).await;
                }
                SseSignal::Failed => {}
                SseSignal::Unsupported => unsupported = true,
            }
        }
        let _ = reader.await;
        if unsupported {
            // The endpoint answers 200 but is not an SSE stream (for example an SPA
            // page). Reconnecting would only flicker, so attach once and stay Ready.
            // The active-turn watcher polls the log instead of the missing stream.
            provider.sse_unsupported.store(true, Ordering::SeqCst);
            if !cancel.load(Ordering::SeqCst) {
                provider.clone().on_sse_connected(port, setup).await;
            }
            return;
        }
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        attempts = attempts.saturating_add(1);
        // A dead bundled-engine port usually means the engine restarted on a new one.
        // Probe it; when the port moved, hand every bundled session to the new port from
        // a separate task (rebinding stops this pump) and never report `stream_lost`.
        if setup && provider.engine_moved_from(port).await {
            tokio::spawn(provider.clone().rebind_engine_sessions());
            return;
        }
        // A held orchestrator grant survives an engine restart when the watch still
        // reports this surface as the owner. Re-resolve the home endpoint, then restart
        // the pump on the new loopback URL/auth instead of reporting stream_lost.
        if !setup && attempts <= 2 {
            if let Some(refreshed) = provider.clone().refresh_writer_endpoint(port).await {
                if refreshed.port != port {
                    ensure_pump(&provider, &refreshed);
                    return;
                }
                {
                    let mut pumps = provider
                        .pumps
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    stop_pump(&mut pumps, port);
                }
                ensure_pump(&provider, &refreshed);
                return;
            }
        }
        if attempts > MAX_SSE_ATTEMPTS {
            provider.stream_lost(port, setup).await;
            return;
        }
        let delay = SSE_BACKOFF[attempts.saturating_sub(1).min(SSE_BACKOFF.len() - 1)];
        tokio::time::sleep(delay).await;
    }
}

enum SseSignal {
    Connected,
    Frame(SseFrame),
    Failed,
    /// 2xx response whose content type is not `text/event-stream`.
    Unsupported,
}

enum SseHead {
    Stream { chunked: bool, remainder: Vec<u8> },
    Unsupported,
}

fn read_sse(endpoint: &ChatEndpoint, sender: mpsc::Sender<SseSignal>, cancel: Arc<AtomicBool>) {
    // Try the detected prefix first; when it answers HTML or a non-SSE type, retry once
    // with the other prefix (a 2.x host serves `/api/event`, a 1.x host `/event`).
    let mut attached = None;
    let mut unsupported = false;
    for prefixed in [endpoint.api_prefix, !endpoint.api_prefix] {
        let mut candidate = endpoint.clone();
        candidate.api_prefix = prefixed;
        let path = prefixed_path(&candidate, "/event");
        let Some(mut stream) = connect_sse(&candidate) else {
            crate::engine::chat::diag::record_event(&path, None, false, prefixed);
            let _ = sender.blocking_send(SseSignal::Failed);
            return;
        };
        match sse_headers(&mut stream) {
            (Some(SseHead::Stream { chunked, remainder }), status) => {
                crate::engine::chat::diag::record_event(&path, status, true, prefixed);
                attached = Some((stream, chunked, remainder));
                break;
            }
            (Some(SseHead::Unsupported), status) => {
                crate::engine::chat::diag::record_event(&path, status, false, prefixed);
                unsupported = true;
            }
            (None, status) => {
                crate::engine::chat::diag::record_event(&path, status, false, prefixed);
                // After an HTML answer on the first path, a failing retry still means
                // "not a stream": stay attached without a reconnect loop.
                let signal = if unsupported {
                    SseSignal::Unsupported
                } else {
                    SseSignal::Failed
                };
                let _ = sender.blocking_send(signal);
                return;
            }
        }
    }
    let Some((mut stream, chunked, remainder)) = attached else {
        if unsupported {
            let _ = sender.blocking_send(SseSignal::Unsupported);
        }
        return;
    };
    if sender.blocking_send(SseSignal::Connected).is_err() {
        return;
    }
    if stream.set_read_timeout(Some(SSE_READ_TIMEOUT)).is_err() {
        return;
    }
    let mut decoder = chunked.then(ChunkedStreamDecoder::new);
    let mut parser = SseParser::new();
    let initial = match decoder.as_mut() {
        Some(decoder) => decoder.push(&remainder),
        None => remainder,
    };
    let mut frames = parser.push(&initial);
    for frame in frames.drain(..) {
        if sender.blocking_send(SseSignal::Frame(frame)).is_err() {
            return;
        }
    }
    let mut idle = Duration::ZERO;
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match stream.read(&mut buffer) {
            Ok(0) => {
                if let Some(frame) = parser.flush()
                    && sender.blocking_send(SseSignal::Frame(frame)).is_err()
                {
                    return;
                }
                return;
            }
            Ok(read) => {
                idle = Duration::ZERO;
                let decoded = match decoder.as_mut() {
                    Some(decoder) => decoder.push(&buffer[..read]),
                    None => buffer[..read].to_vec(),
                };
                for frame in parser.push(&decoded) {
                    if sender.blocking_send(SseSignal::Frame(frame)).is_err() {
                        return;
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                idle = idle.saturating_add(SSE_READ_TIMEOUT);
                if idle >= SSE_IDLE_TIMEOUT {
                    return;
                }
            }
            Err(_) => return,
        }
    }
}

/// Incremental HTTP/1.1 `Transfer-Encoding: chunked` decoder for SSE streams.
///
/// OpenCode serves `/event` with chunked transfer encoding; stripping chunk framing before
/// feeding [`SseParser`] prevents `\r\n<hex>\r\n` boundaries from splitting JSON lines.
struct ChunkedStreamDecoder {
    buf: Vec<u8>,
    remaining: Option<usize>,
    expect_crlf: bool,
    done: bool,
}

impl ChunkedStreamDecoder {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            remaining: None,
            expect_crlf: false,
            done: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        if self.done {
            return Vec::new();
        }
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if self.expect_crlf {
                if self.buf.len() < 2 {
                    break;
                }
                if self.buf.starts_with(b"\r\n") {
                    self.buf.drain(..2);
                } else if self.buf.starts_with(b"\n") {
                    self.buf.drain(..1);
                }
                self.expect_crlf = false;
            }
            if let Some(rem) = self.remaining {
                let take = rem.min(self.buf.len());
                if take == 0 {
                    break;
                }
                out.extend_from_slice(&self.buf[..take]);
                self.buf.drain(..take);
                if take == rem {
                    self.remaining = None;
                    self.expect_crlf = true;
                } else {
                    self.remaining = Some(rem - take);
                }
                continue;
            }
            let Some(pos) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let line = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
            self.buf.drain(..pos + 2);
            let hex = line.split(';').next().unwrap_or("").trim();
            let Ok(size) = usize::from_str_radix(hex, 16) else {
                self.done = true;
                break;
            };
            if size == 0 {
                self.done = true;
                break;
            }
            self.remaining = Some(size);
        }
        out
    }
}

/// Builds one request head.
///
/// The returned string can carry the loopback credential, so it is zeroized on drop.
/// It is written straight to the socket and never logged.
/// Applies the OpenCode 2.x `/api` prefix to a request path when the endpoint uses it.
fn prefixed_path(endpoint: &ChatEndpoint, path: &str) -> String {
    if endpoint.api_prefix && path != "/api" && !path.starts_with("/api/") {
        format!("/api{path}")
    } else {
        path.to_owned()
    }
}

/// Unwraps the OpenCode 2.x `{"data": [...]}` message-list envelope into a bare array.
fn unwrap_data_envelope(body: Vec<u8>) -> Vec<u8> {
    let Ok(Value::Object(mut map)) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    match map.remove("data") {
        Some(data @ Value::Array(_)) => serde_json::to_vec(&data).unwrap_or(body),
        _ => body,
    }
}

fn request_head(
    endpoint: &ChatEndpoint,
    method: &str,
    path: &str,
    accept: &str,
    content_length: Option<usize>,
) -> Zeroizing<String> {
    let mut head = Zeroizing::new(String::with_capacity(256));
    head.push_str(method);
    head.push(' ');
    head.push_str(&prefixed_path(endpoint, path));
    head.push_str(" HTTP/1.1\r\nHost: ");
    head.push_str(endpoint.host.host_header());
    head.push_str("\r\nAccept: ");
    head.push_str(accept);
    head.push_str("\r\n");
    if accept == "application/json" {
        head.push_str("Content-Type: application/json\r\n");
    }
    if let Some(auth) = &endpoint.auth {
        head.push_str(&auth.header);
        head.push_str(": ");
        head.push_str(auth.value.as_str());
        head.push_str("\r\n");
    }
    if let Some(token) = &endpoint.bridge_token {
        head.push_str(HOME_BRIDGE_TOKEN_HEADER);
        head.push_str(": ");
        head.push_str(token.as_str());
        head.push_str("\r\n");
    }
    if let Some(directory) = &endpoint.directory {
        head.push_str("x-opencode-directory: ");
        head.push_str(&header_value(directory));
        head.push_str("\r\n");
    }
    if let Some(length) = content_length {
        head.push_str("Content-Length: ");
        head.push_str(&length.to_string());
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    head
}

fn connect_sse(endpoint: &ChatEndpoint) -> Option<TcpStream> {
    let address = endpoint.socket_address();
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(SSE_HEADER_TIMEOUT)).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    let request = request_head(endpoint, "GET", "/event", "text/event-stream", None);
    stream.write_all(request.as_bytes()).ok()?;
    Some(stream)
}

fn sse_headers(stream: &mut TcpStream) -> (Option<SseHead>, Option<u16>) {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4 * 1024];
    let status_seen: Option<u16> = None;
    loop {
        let boundary = raw.windows(4).position(|window| window == b"\r\n\r\n");
        if let Some(boundary) = boundary {
            let head = String::from_utf8_lossy(&raw[..boundary]);
            let status = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|code| code.parse::<u16>().ok());
            if !matches!(status, Some(200..=299)) {
                return (None, status);
            }
            let chunked = head.lines().any(|line| {
                let lower = line.to_ascii_lowercase();
                lower.starts_with("transfer-encoding:") && lower.contains("chunked")
            });
            let event_stream = head.lines().any(|line| {
                let lower = line.to_ascii_lowercase();
                lower.starts_with("content-type:") && lower.contains("text/event-stream")
            });
            if !event_stream {
                return (Some(SseHead::Unsupported), status);
            }
            return (
                Some(SseHead::Stream {
                    chunked,
                    remainder: raw[boundary + 4..].to_vec(),
                }),
                status,
            );
        }
        if raw.len() > 64 * 1024 {
            return (None, status_seen);
        }
        match stream.read(&mut chunk) {
            Ok(0) => return (None, status_seen),
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return (None, status_seen);
            }
            Err(_) => return (None, status_seen),
        }
    }
}

#[derive(Debug)]
struct ChatResponse {
    status: u16,
    body: Vec<u8>,
}

fn http_request(
    endpoint: &ChatEndpoint,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    read_timeout: Duration,
) -> Result<ChatResponse, SpiritError> {
    if !path.starts_with('/') {
        return Err(SpiritError::new(
            SpiritErrorCode::Internal,
            "the local chat path is invalid",
        ));
    }
    let address = endpoint.socket_address();
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
        .map_err(|_| engine_unavailable_error())?;
    stream
        .set_read_timeout(Some(read_timeout))
        .map_err(|_| engine_request_error("the local engine read timeout could not be set"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .map_err(|_| engine_request_error("the local engine write timeout could not be set"))?;
    let body = body.unwrap_or_default();
    let request = request_head(endpoint, method, path, "application/json", Some(body.len()));
    stream
        .write_all(request.as_bytes())
        .map_err(|error| request_io_error(&error))?;
    if !body.is_empty() {
        stream
            .write_all(body)
            .map_err(|error| request_io_error(&error))?;
    }
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| request_io_error(&error))?;
        if read == 0 {
            break;
        }
        if raw.len() + read > MAX_HTTP_BODY {
            return Err(engine_request_error(
                "the local engine response exceeded the local size cap",
            ));
        }
        raw.extend_from_slice(&chunk[..read]);
    }
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> Result<ChatResponse, SpiritError> {
    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| engine_request_error("the local engine response has no HTTP headers"))?;
    let headers = String::from_utf8_lossy(&raw[..boundary]);
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| engine_request_error("the local engine response has no HTTP status"))?;
    let body = &raw[boundary + 4..];
    let chunked = headers.lines().skip(1).any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    Ok(ChatResponse { status, body })
}

fn decode_chunked(input: &[u8]) -> Result<Vec<u8>, SpiritError> {
    let mut output = Vec::new();
    let mut cursor = 0;
    loop {
        let line_end = input[cursor..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| engine_request_error("the local engine response is malformed"))?;
        let header = std::str::from_utf8(&input[cursor..cursor + line_end])
            .map_err(|_| engine_request_error("the local engine response is malformed"))?;
        let size = usize::from_str_radix(header.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| engine_request_error("the local engine response is malformed"))?;
        cursor += line_end + 2;
        if size == 0 {
            break;
        }
        if cursor + size > input.len() {
            return Err(engine_request_error(
                "the local engine response is truncated",
            ));
        }
        output.extend_from_slice(&input[cursor..cursor + size]);
        cursor += size;
        if input.get(cursor..cursor + 2) == Some(b"\r\n") {
            cursor += 2;
        }
    }
    Ok(output)
}

fn request_io_error(error: &std::io::Error) -> SpiritError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => turn_timeout_error(),
        std::io::ErrorKind::ConnectionRefused
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::NotFound => engine_unavailable_error(),
        _ => engine_request_error("the local engine request failed"),
    }
}

fn header_value(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

fn safe_native_id(native: &str) -> Result<String, SpiritError> {
    if native.is_empty()
        || native.len() > 200
        || !native
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(engine_request_error(
            "the local engine returned an unusable session id",
        ));
    }
    Ok(native.to_owned())
}

fn ensure_success(response: &ChatResponse) -> Result<(), SpiritError> {
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(map_http_status(response.status))
    }
}

/// The seat view of an orchestrator-reported model: the catalog entry when it lists one
/// (label, variants, context), otherwise a minimal orchestrator-owned view.
fn model_view_for(observed: &ChatTurnModel, available: &[ChatModelView]) -> ChatModelView {
    let qualified = format!("{}/{}", observed.provider, observed.id);
    available
        .iter()
        .find(|model| {
            model.provider == observed.provider
                && (model.id == qualified || model.id == observed.id)
        })
        .cloned()
        .unwrap_or_else(|| ChatModelView {
            id: qualified,
            label: observed.id.clone(),
            provider: observed.provider.clone(),
            tier: ChatModelTier::Orchestrator,
            context_tokens: None,
            variants: None,
        })
}

fn preferred_setup_model(available: &[ChatModelView]) -> Option<ChatModelView> {
    available
        .iter()
        .find(|model| model.tier == ChatModelTier::Included)
        .or_else(|| {
            available
                .iter()
                .find(|model| model.tier == ChatModelTier::Byok)
        })
        .cloned()
}

fn validate_model_id(model_id: &str) -> Result<String, SpiritError> {
    let model_id = model_id.trim();
    if model_id.is_empty()
        || model_id.len() > 200
        || model_id
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(SpiritError::invalid_input(
            "model",
            "choose a model from the available list",
        ));
    }
    Ok(model_id.to_owned())
}

/// Marks an `AGENTS.md` StackSpirit wrote, so a refresh may replace it but never an
/// owner-authored file.
const AGENTS_MARKER: &str = "<!-- stackspirit:orchestrator-context -->";

/// The project-orchestrator instructions. The pinned engine ignores workspace `AGENTS.md`
/// (project config is disabled), so they travel as the per-message system prompt.
///
/// With a known StackSpirit universal session it names the project and session id and, when the
/// `stackspirit` MCP server is wired, tells the model to read the real fleet state through it.
/// It never carries a secret, a token, a pairing code or a path.
fn orchestrator_system_prompt(
    session: &ChatSessionId,
    context: Option<(&KnownOrchestratorSession, bool)>,
) -> String {
    let scope = match session {
        ChatSessionId::Project(name) => format!("the project `{name}`"),
        _ => "the user's whole StackSpirit fleet".to_owned(),
    };
    let mut prompt = format!(
        "You are the StackSpirit orchestrator for {scope}. Work in your own workspace, use \
your tools when they help (the user approves each sensitive action), and keep replies \
direct and practical. Never ask for or print passwords, API keys, tokens or pairing codes."
    );
    if let (ChatSessionId::Project(name), Some((known, wired))) = (session, context) {
        prompt.push_str(&format!(
            "\n\nYou are connected to the StackSpirit universal session `{}` for the project `{name}` \
on the user's VPS.",
            known.session_id
        ));
        if wired {
            prompt.push_str(
                " Your `stackspirit` MCP tools are live. At the start of a conversation call \
`session_resume` to load the session context, then use `fleet_status`, `fleet_queue` and \
`inbox_list` for the real fleet state before you answer questions about jobs, workers or \
the inbox. Do not guess what those tools return.",
            );
        } else {
            prompt.push_str(
                " The `stackspirit` MCP tools are not wired into this chat yet, so you cannot read \
the live fleet state; say so plainly instead of guessing.",
            );
        }
    }
    prompt
}

fn with_system_prompt(body: &[u8], prompt: &str) -> Vec<u8> {
    match serde_json::from_slice::<Value>(body) {
        Ok(mut document) => {
            document["system"] = Value::String(prompt.to_owned());
            serde_json::to_vec(&document).unwrap_or_else(|_| body.to_vec())
        }
        Err(_) => body.to_vec(),
    }
}

/// Creates `workspaces/{global,project/<name>}` with a project-orchestrator `AGENTS.md`.
///
/// A file StackSpirit wrote earlier (the bare fallback text or a previous refresh) is
/// replaced so it carries the current non-secret StackSpirit context; an owner-authored file is
/// left alone.
fn prepare_orchestrator_workspace(
    directory: &Path,
    session: &ChatSessionId,
    project: &str,
    known: Option<&KnownOrchestratorSession>,
) -> Result<(), SpiritError> {
    let fail = || {
        SpiritError::new(
            SpiritErrorCode::Engine,
            "could not prepare the orchestrator workspace",
        )
    };
    std::fs::create_dir_all(directory).map_err(|_| fail())?;
    let agents = directory.join("AGENTS.md");
    let replaceable = match std::fs::read_to_string(&agents) {
        Ok(existing) => {
            existing.starts_with(AGENTS_MARKER)
                || existing.starts_with(&format!("# {project} orchestrator\n"))
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    if replaceable {
        let context = known.map(|known| (known, known.mcp_command().is_some()));
        let text = format!(
            "{AGENTS_MARKER}\n# {project} orchestrator\n\n{}\n",
            orchestrator_system_prompt(session, context)
        );
        std::fs::write(agents, text).map_err(|_| fail())?;
    }
    Ok(())
}

fn message_body(
    model: Option<&ChatModelView>,
    text: &str,
    message_id: &str,
    variant: Option<&str>,
    attachments: &[super::ChatAttachment],
) -> Vec<u8> {
    let mut parts = vec![json!({ "type": "text", "text": text })];
    for item in attachments {
        parts.push(json!({
            "type": "file",
            "mime": item.mime,
            "filename": item.filename,
            "url": item.url,
        }));
    }
    let mut body = json!({
        "messageID": message_id,
        "parts": parts,
    });
    if let Some(variant) = variant {
        body["variant"] = json!(variant);
    }
    if let Some(model) = model {
        let (provider, model_id) = model
            .id
            .split_once('/')
            .unwrap_or(("opencode", model.id.as_str()));
        body["model"] = json!({
            "providerID": provider,
            "modelID": model_id,
        });
    }
    serde_json::to_vec(&body).unwrap_or_default()
}

/// Opens the cross-surface handoff preamble OpenCode 2.x receives inside the prompt text.
const HANDOFF_OPEN: &str = "[Cross-surface session context before takeover]";
/// Closes the handoff preamble; `parse_log` strips everything up to and including it.
const HANDOFF_CLOSE: &str = "[End cross-surface session context]";

/// Removes a leading handoff preamble from a user turn echoed back by the engine log, so the
/// transcript shows only what the user typed.
fn strip_handoff_preamble(text: &str) -> &str {
    let Some(rest) = text.strip_prefix(HANDOFF_OPEN) else {
        return text;
    };
    match rest.split_once(HANDOFF_CLOSE) {
        Some((_, after)) => after.trim_start(),
        None => text,
    }
}

/// Converts a 1.x message body into the OpenCode 2.x `prompt` body: `{ id, text, files? }`.
/// The prompt route has no per-turn model or variant, so neither is ever carried over, and
/// it ignores `system`: a cross-surface `handoff` rides as a bounded preamble of the text.
fn prompt_body_from_message(message: &[u8], handoff: Option<&str>) -> Vec<u8> {
    let Ok(value) = serde_json::from_slice::<Value>(message) else {
        return message.to_vec();
    };
    let parts = value
        .get("parts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let text = parts
        .iter()
        .find(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .and_then(|part| part.get("text").and_then(Value::as_str))
        .unwrap_or_default();
    let files: Vec<Value> = parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("file"))
        .filter_map(|part| {
            let uri = part.get("url").and_then(Value::as_str)?;
            let mut file = json!({ "uri": uri });
            if let Some(name) = part.get("filename").and_then(Value::as_str) {
                file["name"] = json!(name);
            }
            Some(file)
        })
        .collect();
    let text = match handoff.map(str::trim).filter(|handoff| !handoff.is_empty()) {
        Some(handoff) => format!("{HANDOFF_OPEN}\n{handoff}\n{HANDOFF_CLOSE}\n\n{text}"),
        None => text.to_owned(),
    };
    let mut body = json!({ "text": text });
    if let Some(id) = value.get("messageID").and_then(Value::as_str) {
        body["id"] = json!(id);
    }
    if !files.is_empty() {
        body["files"] = Value::Array(files);
    }
    serde_json::to_vec(&body).unwrap_or_default()
}

/// How far apart (seconds) a live and a mirrored turn with equal text may be and still count
/// as the same turn. Keeps a recent cross-surface "ok" from being swallowed by an old one.
const MIRROR_MATCH_WINDOW_SECS: u64 = 600;

/// Merges the home-mirrored user/assistant turns with the live native log.
///
/// A mirrored turn the live log already holds (matched by native id, else by role and text
/// within [`MIRROR_MATCH_WINDOW_SECS`], each live turn used once) is dropped. Every other
/// mirrored turn (for example one an Antigravity client appended to the home) is merged
/// chronologically by timestamp; equal timestamps keep live turns first, then mirrored
/// turns in their original order.
#[cfg(test)]
fn merge_mirrored(live: Vec<ChatMessage>, mirrored: &[MirroredMessage]) -> Vec<ChatMessage> {
    merge_mirrored_split(live, mirrored).0
}

/// [`merge_mirrored`] that also returns `(merged, unseen)`: `unseen` holds only the mirrored
/// turns the live log did not already hold, oldest to newest.
fn merge_mirrored_split(
    mut live: Vec<ChatMessage>,
    mirrored: &[MirroredMessage],
) -> (Vec<ChatMessage>, Vec<ChatMessage>) {
    live.sort_by_key(|message| message.created_at);
    if mirrored.is_empty() {
        return (live, Vec::new());
    }
    // A mirrored turn without a timestamp inherits its neighbour's, so it keeps its place in
    // the mirror's own order instead of jumping to "now".
    let stamps: Vec<Option<Timestamp>> = mirrored
        .iter()
        .map(|item| item.at.as_deref().and_then(|at| Timestamp::parse(at).ok()))
        .collect();
    let mut used = vec![false; live.len()];
    let mut extra: Vec<ChatMessage> = Vec::new();
    for (index, item) in mirrored.iter().enumerate() {
        let role = if item.user {
            ChatRole::User
        } else {
            ChatRole::Assistant
        };
        let origin = if item.user {
            ChatMessageOrigin::User
        } else {
            ChatMessageOrigin::Model
        };
        let explicit = stamps[index];
        let at = explicit
            .or_else(|| stamps[..index].iter().rev().find_map(|stamp| *stamp))
            .or_else(|| stamps[index..].iter().find_map(|stamp| *stamp))
            .unwrap_or_else(Timestamp::epoch);
        let id = item
            .native_id
            .clone()
            .or_else(|| item.seq.map(|seq| format!("mirror_seq_{seq}")))
            .unwrap_or_else(|| format!("mirror_{index}"));
        let message = ChatMessage::from_text(id, role, origin, &item.text, at);
        let close = |candidate: &ChatMessage| {
            saturating_age_secs(candidate.created_at, at) <= MIRROR_MATCH_WINDOW_SECS
                && saturating_age_secs(at, candidate.created_at) <= MIRROR_MATCH_WINDOW_SECS
        };
        let found = live.iter().enumerate().position(|(slot, candidate)| {
            !used[slot]
                && candidate.role == message.role
                && (candidate.id == message.id
                    || (candidate.text == message.text && (explicit.is_none() || close(candidate))))
        });
        match found {
            Some(slot) => used[slot] = true,
            None => extra.push(message),
        }
    }
    if extra.is_empty() {
        return (live, Vec::new());
    }
    extra.sort_by_key(|message| message.created_at);
    let unseen = extra.clone();
    // Stable merge: both sequences are sorted by created_at; a mirrored turn goes after every
    // live turn that is not newer than it.
    let mut merged = Vec::with_capacity(live.len() + extra.len());
    let mut extra = extra.into_iter().peekable();
    for message in live {
        while let Some(next) = extra.peek() {
            if next.created_at < message.created_at {
                merged.push(extra.next().unwrap_or_else(|| unreachable!()));
            } else {
                break;
            }
        }
        merged.push(message);
    }
    merged.extend(extra);
    (merged, unseen)
}

const UNSEEN_MAX_TURNS: usize = 40;
const UNSEEN_MAX_TURN_CHARS: usize = 2_000;
const UNSEEN_MAX_TOTAL_CHARS: usize = 30_000;

/// The system-prompt block that hands an orchestrator the turns it missed while this
/// surface was not attached. Keeps the newest 40 turns, each cut to 2,000 characters, and
/// drops the oldest first to stay under a total bound.
fn unseen_context_prompt(unseen: &[ChatMessage]) -> String {
    let start = unseen.len().saturating_sub(UNSEEN_MAX_TURNS);
    let mut lines: Vec<String> = unseen[start..]
        .iter()
        .map(|message| {
            let who = if message.role == ChatRole::User {
                "User"
            } else {
                "Assistant"
            };
            let full = message.text.join("\n");
            let text: String = full.chars().take(UNSEEN_MAX_TURN_CHARS).collect();
            let cut = if full.chars().count() > UNSEEN_MAX_TURN_CHARS {
                " …[truncated]"
            } else {
                ""
            };
            format!("[{who}] {text}{cut}")
        })
        .collect();
    let mut total: usize = lines.iter().map(|line| line.chars().count() + 2).sum();
    while lines.len() > 1 && total > UNSEEN_MAX_TOTAL_CHARS {
        total -= lines.remove(0).chars().count() + 2;
    }
    format!(
        "\n\nThis StackSpirit session continued on another StackSpirit surface while this \
surface was not attached. Those turns are listed below, oldest first. Treat them as prior \
conversation context and continue seamlessly from the very last turn without asking the \
user to repeat themselves.\n\n{}",
        lines.join("\n\n")
    )
}

fn entry_timestamp(entry: &Value) -> Option<Timestamp> {
    let time = entry
        .get("time")
        .or_else(|| entry.get("info").and_then(|info| info.get("time")))?;
    time.get("created")
        .or_else(|| time.get("completed"))
        .and_then(Value::as_i64)
        .map(Timestamp::from_unix_millis)
}

fn parse_log(body: &[u8], now: Timestamp) -> Vec<ChatMessage> {
    let Ok(document) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Value::Array(entries) = document else {
        return Vec::new();
    };
    // An entry without a timestamp inherits its neighbour's instead of jumping to `now`
    // and landing out of order after newer cross-surface turns.
    let stamps: Vec<Option<Timestamp>> = entries.iter().map(entry_timestamp).collect();
    let mut messages: Vec<ChatMessage> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let fallback_at = stamps[index]
            .or_else(|| stamps[..index].iter().rev().find_map(|stamp| *stamp))
            .or_else(|| stamps[index..].iter().find_map(|stamp| *stamp))
            .unwrap_or(now);
        if let Some(message) = parse_v2_item(entry, index, fallback_at) {
            match messages
                .iter_mut()
                .find(|existing| existing.id == message.id)
            {
                Some(existing) => *existing = message,
                None => messages.push(message),
            }
            continue;
        }
        let info = entry.get("info").unwrap_or(entry);
        let Some(role) = info.get("role").and_then(Value::as_str) else {
            continue;
        };
        let (role, origin) = match role {
            "user" => (ChatRole::User, ChatMessageOrigin::User),
            "assistant" => (ChatRole::Assistant, ChatMessageOrigin::Model),
            _ => continue,
        };
        let parts = entry.get("parts").and_then(Value::as_array);
        let mut text = parts.map(|parts| render_parts(parts)).unwrap_or_default();
        if role == ChatRole::User {
            text = strip_handoff_preamble(&text).to_owned();
        }
        let tools = if role == ChatRole::Assistant {
            parts.and_then(|parts| parse_tool_parts(parts))
        } else {
            None
        };
        if text.is_empty() && tools.is_none() {
            continue;
        }
        let id = info
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map_or_else(|| format!("log:{index}"), str::to_owned);
        let created_at = fallback_at;
        let mut message = ChatMessage::from_text(id.clone(), role, origin, &text, created_at);
        message.tools = tools;
        if let Some(existing) = messages.iter_mut().find(|existing| existing.id == id) {
            *existing = message;
        } else {
            messages.push(message);
        }
    }
    messages
}

/// A provider/model pair from a v2 `ModelRef` (`{ id, providerID, variant? }`).
fn v2_model_ref(value: &Value) -> Option<ChatTurnModel> {
    let id = value.get("id").and_then(Value::as_str)?.trim();
    let provider = value
        .get("providerID")
        .or_else(|| value.get("providerId"))
        .and_then(Value::as_str)?
        .trim();
    (!id.is_empty() && !provider.is_empty()).then(|| ChatTurnModel {
        provider: provider.to_owned(),
        id: id.to_owned(),
    })
}

fn v2_created(entry: &Value, now: Timestamp) -> Timestamp {
    entry
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(Value::as_i64)
        .map_or(now, Timestamp::from_unix_millis)
}

/// Reads one OpenCode 2.x session item (`user`, `assistant`, `model-switched`). Items that
/// carry no `type` (1.x `{info, parts}` entries) or another type return `None`.
fn parse_v2_item(entry: &Value, index: usize, now: Timestamp) -> Option<ChatMessage> {
    let kind = entry.get("type").and_then(Value::as_str)?;
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map_or_else(|| format!("log:{index}"), str::to_owned);
    let created_at = v2_created(entry, now);
    match kind {
        "user" => {
            let text = strip_handoff_preamble(entry.get("text").and_then(Value::as_str)?);
            if text.is_empty() {
                return None;
            }
            Some(ChatMessage::from_text(
                id,
                ChatRole::User,
                ChatMessageOrigin::User,
                text,
                created_at,
            ))
        }
        "assistant" => {
            let text = entry
                .get("content")
                .and_then(Value::as_array)
                .map(|content| render_parts(content))
                .unwrap_or_default();
            let model = entry.get("model").and_then(v2_model_ref);
            let failed = entry.get("finish").and_then(Value::as_str) == Some("error")
                || entry.get("error").is_some_and(|error| !error.is_null());
            let error = failed.then(|| ChatTurnError {
                kind: entry
                    .get("error")
                    .and_then(|error| error.get("type"))
                    .and_then(Value::as_str)
                    .map(|kind| kind.chars().take(64).collect::<String>())
                    .filter(|kind| !kind.is_empty())
                    .unwrap_or_else(|| "unknown".to_owned()),
                model: model.clone(),
            });
            if text.is_empty() && error.is_none() {
                return None;
            }
            let mut message = ChatMessage::from_text(
                id,
                ChatRole::Assistant,
                ChatMessageOrigin::Model,
                &text,
                created_at,
            );
            message.error = error;
            Some(message)
        }
        "model-switched" => {
            let model = entry.get("model").and_then(v2_model_ref)?;
            let mut message = ChatMessage::from_text(
                id,
                ChatRole::Assistant,
                ChatMessageOrigin::App,
                "",
                created_at,
            );
            message.model_switch = Some(model);
            Some(message)
        }
        _ => None,
    }
}

/// The model a session is on: the newest `model-switched` item or assistant `model`.
fn session_model_from_log(body: &[u8]) -> Option<ChatTurnModel> {
    let Ok(Value::Array(entries)) = serde_json::from_slice::<Value>(body) else {
        return None;
    };
    let mut best: Option<(i64, usize, ChatTurnModel)> = None;
    for (index, entry) in entries.iter().enumerate() {
        let model = match entry.get("type").and_then(Value::as_str) {
            Some("model-switched" | "assistant") => entry.get("model").and_then(v2_model_ref),
            _ => None,
        };
        let Some(model) = model else { continue };
        let created = entry
            .get("time")
            .and_then(|time| time.get("created"))
            .and_then(Value::as_i64)
            .unwrap_or(i64::MIN);
        if best
            .as_ref()
            .is_none_or(|(time, at, _)| (created, index) >= (*time, *at))
        {
            best = Some((created, index, model));
        }
    }
    best.map(|(_, _, model)| model)
}

/// Token buckets of one assistant message (or one step).
#[derive(Default, Clone, Copy)]
struct UsageTotals {
    total: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    reasoning: u64,
    saw_total: bool,
    saw_input: bool,
    saw_output: bool,
    saw_cache_read: bool,
    saw_cache_write: bool,
    saw_reasoning: bool,
    seen: bool,
    cost: f64,
    saw_cost: bool,
}

macro_rules! add_bucket {
    ($self:ident, $tokens:ident, $path:expr, $field:ident, $saw:ident) => {
        if let Some(value) = token_count($tokens.pointer($path)) {
            $self.$field = $self.$field.saturating_add(value);
            $self.$saw = true;
            $self.seen = true;
        }
    };
}

impl UsageTotals {
    fn add_tokens(&mut self, tokens: &Value) {
        add_bucket!(self, tokens, "/total", total, saw_total);
        add_bucket!(self, tokens, "/input", input, saw_input);
        add_bucket!(self, tokens, "/output", output, saw_output);
        add_bucket!(self, tokens, "/reasoning", reasoning, saw_reasoning);
        add_bucket!(self, tokens, "/cache/read", cache_read, saw_cache_read);
        add_bucket!(self, tokens, "/cache/write", cache_write, saw_cache_write);
    }

    fn merge(&mut self, other: &Self) {
        macro_rules! m {
            ($field:ident, $saw:ident) => {
                if other.$saw {
                    self.$field = self.$field.saturating_add(other.$field);
                    self.$saw = true;
                }
            };
        }
        m!(input, saw_input);
        m!(output, saw_output);
        m!(reasoning, saw_reasoning);
        m!(cache_read, saw_cache_read);
        m!(cache_write, saw_cache_write);
        self.total = self.total.saturating_add(other.context_tokens());
        self.saw_total |= other.seen && other.has_tokens();
        self.seen |= other.seen;
        if other.saw_cost {
            self.cost += other.cost;
            self.saw_cost = true;
        }
    }

    fn has_tokens(&self) -> bool {
        self.saw_total
            || self.saw_input
            || self.saw_output
            || self.saw_reasoning
            || self.saw_cache_read
            || self.saw_cache_write
    }

    /// `input + output + reasoning + cache_read + cache_write`, or the engine's own
    /// `total` when it reports one.
    fn context_tokens(&self) -> u64 {
        if self.saw_total {
            return self.total;
        }
        self.input
            .saturating_add(self.output)
            .saturating_add(self.reasoning)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }
}

fn token_count(value: Option<&Value>) -> Option<u64> {
    value.and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_i64().and_then(|count| u64::try_from(count).ok()))
            .or_else(|| {
                value
                    .as_f64()
                    .filter(|count| count.is_finite() && *count >= 0.0)
                    .map(|count| count.round() as u64)
            })
    })
}

fn time_ms(time: Option<&Value>, key: &str) -> Option<i64> {
    time.and_then(|time| time.get(key))
        .and_then(|value| value.as_i64().or_else(|| value.as_f64().map(|v| v as i64)))
}

/// The model one assistant log item ran on: 2.x `model: {id, providerID}`, 1.x
/// `modelID` / `providerID` on the message info.
fn assistant_model(info: &Value) -> Option<ChatTurnModel> {
    if let Some(model) = info.get("model").and_then(v2_model_ref) {
        return Some(model);
    }
    let id = info.get("modelID").and_then(Value::as_str)?.trim();
    let provider = info.get("providerID").and_then(Value::as_str)?.trim();
    (!id.is_empty() && !provider.is_empty()).then(|| ChatTurnModel {
        provider: provider.to_owned(),
        id: id.to_owned(),
    })
}

/// Looks a model's context window up in the engine's model list. `ChatModelView::id` is
/// `provider/model`; the provider-native id may itself contain slashes.
fn context_limit_for(models: &[ChatModelView], model: &ChatTurnModel) -> Option<u64> {
    let joined = format!("{}/{}", model.provider, model.id);
    models
        .iter()
        .find(|candidate| candidate.id == joined)
        .or_else(|| {
            models
                .iter()
                .find(|candidate| candidate.provider == model.provider && candidate.id == model.id)
        })
        .and_then(|candidate| candidate.context_tokens)
}

/// The usage a log parse produced plus the model of the latest reporting message.
struct ParsedUsage {
    usage: ChatUsageView,
    model: Option<ChatTurnModel>,
}

fn parse_usage_inner(body: &[u8]) -> Option<ParsedUsage> {
    let Ok(Value::Array(entries)) = serde_json::from_slice::<Value>(body) else {
        return None;
    };
    let mut totals = UsageTotals::default();
    let mut turns = 0_u64;
    let mut steps = 0_u64;
    let mut last_context = None;
    let mut last_model = None;
    let mut duration_ms = 0_i64;
    let mut saw_duration = false;
    let mut decode_ms = 0_i64;
    let mut decode_tokens = 0_u64;
    for entry in &entries {
        // 1.x entries are `{info, parts}`; 2.x items are flat with a `type` tag.
        let info = entry.get("info").unwrap_or(entry);
        let kind = info
            .get("role")
            .or_else(|| info.get("type"))
            .and_then(Value::as_str);
        // A compaction boundary: pre-compaction token counts no longer describe the live
        // context window, so drop them until a fresh post-compaction turn reports.
        let has_compaction_part =
            entry
                .get("parts")
                .and_then(Value::as_array)
                .is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part.get("type").and_then(Value::as_str) == Some("compaction"))
                });
        let is_summary = info.get("summary").and_then(Value::as_bool) == Some(true);
        if has_compaction_part || is_summary || kind == Some("compaction") {
            last_context = None;
        }
        match kind {
            Some("user") => {
                turns = turns.saturating_add(1);
                continue;
            }
            Some("assistant") => {}
            _ => continue,
        }
        let step_parts: Vec<&Value> = entry
            .get("parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter(|part| {
                        matches!(
                            part.get("type").and_then(Value::as_str),
                            Some("step-finish" | "step_finish")
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut message = UsageTotals::default();
        // The latest LLM call's own size: the last step that reported tokens.
        let mut last_step = UsageTotals::default();
        if step_parts.is_empty() {
            if let Some(tokens) = info.get("tokens") {
                message.add_tokens(tokens);
            }
        } else {
            for part in &step_parts {
                if let Some(tokens) = part.get("tokens") {
                    message.add_tokens(tokens);
                    let mut step = UsageTotals::default();
                    step.add_tokens(tokens);
                    if step.seen {
                        last_step = step;
                    }
                }
            }
        }
        if message.seen {
            if !is_summary {
                last_context = Some(if step_parts.is_empty() || !last_step.seen {
                    message.context_tokens()
                } else {
                    last_step.context_tokens()
                });
            }
            if let Some(model) = assistant_model(info) {
                last_model = Some(model);
            }
            steps = steps.saturating_add(if step_parts.is_empty() {
                1
            } else {
                step_parts.len() as u64
            });
            totals.merge(&message);
            // Timing: 2.x reports `firstToken`/`streamed`/`completed`, so decode time is
            // first token to end of stream. 1.x has only `created`/`completed`.
            let time = info.get("time");
            let created = time_ms(time, "created");
            let completed = time_ms(time, "completed");
            let generated = message.output.saturating_add(message.reasoning);
            if let (Some(created), Some(completed)) = (created, completed) {
                if completed >= created {
                    duration_ms += completed - created;
                    saw_duration = true;
                }
            }
            let stream_end = time_ms(time, "streamed").or(completed);
            let decode_start = time_ms(time, "firstToken").or(created);
            if let (Some(start), Some(end)) = (decode_start, stream_end) {
                if end > start && generated > 0 {
                    decode_ms += end - start;
                    decode_tokens = decode_tokens.saturating_add(generated);
                }
            }
        }
        let cost = if step_parts.is_empty() {
            info.get("cost").and_then(Value::as_f64)
        } else {
            let mut sum = 0.0;
            let mut seen = false;
            for part in &step_parts {
                if let Some(value) = part.get("cost").and_then(Value::as_f64) {
                    sum += value;
                    seen = true;
                }
            }
            seen.then_some(sum)
        };
        if let Some(cost) = cost {
            totals.cost += cost;
            totals.saw_cost = true;
            totals.seen = true;
        }
    }
    if !totals.seen {
        return None;
    }
    let round1 = |value: f64| (value * 10.0).round() / 10.0;
    let prompt = totals
        .input
        .saturating_add(totals.cache_read)
        .saturating_add(totals.cache_write);
    let cache_hit_percent = (totals.saw_cache_read && prompt > 0)
        .then(|| round1((totals.cache_read as f64 / prompt as f64 * 100.0).min(100.0)));
    let tokens_per_second = (decode_ms > 0 && decode_tokens > 0)
        .then(|| round1(decode_tokens as f64 / (decode_ms as f64 / 1000.0)));
    let usage = ChatUsageView {
        context_tokens_used: last_context,
        input_tokens: totals.saw_input.then_some(totals.input),
        output_tokens: totals.saw_output.then_some(totals.output),
        reasoning_tokens: totals.saw_reasoning.then_some(totals.reasoning),
        cache_read_tokens: totals.saw_cache_read.then_some(totals.cache_read),
        cache_write_tokens: totals.saw_cache_write.then_some(totals.cache_write),
        total_tokens: totals.has_tokens().then_some(totals.total),
        cache_hit_percent,
        turns,
        steps,
        tokens_per_second,
        duration_ms: saw_duration.then(|| u64::try_from(duration_ms).unwrap_or(0)),
        cost_usd: totals.saw_cost.then_some(totals.cost),
        ..ChatUsageView::default()
    };
    Some(ParsedUsage {
        usage,
        model: last_model,
    })
}

/// Parses assistant token, timing and cost metadata from an OpenCode message log, for both
/// the 1.x `{info, parts}` and the 2.x flat session-item shapes.
///
/// Step parts win over message totals when present so a multi-step 1.x turn is not
/// double-counted. Each field stays `None` unless at least one message reported it.
/// `context_limit` is the fallback window when the log's own model is not in `models`.
#[cfg(test)]
fn parse_usage(body: &[u8], context_limit: Option<u64>) -> Option<ChatUsageView> {
    parse_usage_with_models(body, &[], context_limit)
}

fn parse_usage_with_models(
    body: &[u8],
    models: &[ChatModelView],
    fallback_limit: Option<u64>,
) -> Option<ChatUsageView> {
    let parsed = parse_usage_inner(body)?;
    let limit = parsed
        .model
        .as_ref()
        .and_then(|model| context_limit_for(models, model))
        .or(fallback_limit);
    Some(parsed.usage.with_context_limit(limit))
}

/// Returns the id of the newest completed `session_compact` tool call in the latest turn
/// (the messages after the last user message). MCP tools are named `<server>_<tool>`.
fn session_compact_call(messages: &[ChatMessage]) -> Option<String> {
    messages
        .iter()
        .rev()
        .take_while(|message| message.role != ChatRole::User)
        .filter_map(|message| message.tools.as_ref())
        .flat_map(|tools| tools.iter().rev())
        .find(|tool| {
            tool.status == ChatToolStatus::Completed
                && (tool.name == "session_compact" || tool.name.ends_with("_session_compact"))
        })
        .map(|tool| tool.id.clone())
}

/// Reads OpenCode `type: "tool"` parts into compact redacted rows.
///
/// Only the tool name, its status and a short hint taken from a known input field are
/// kept. Output, metadata and error text are never read, so a tool result cannot leak.
fn parse_tool_parts(parts: &[Value]) -> Option<Vec<ChatToolActivity>> {
    let tools: Vec<ChatToolActivity> = parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("tool"))
        .filter_map(|part| {
            let id = part
                .get("id")
                .or_else(|| part.get("callID"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())?;
            let name = part.get("tool").and_then(Value::as_str)?;
            let state = part.get("state");
            let status = match state
                .and_then(|state| state.get("status"))
                .and_then(Value::as_str)
            {
                Some("running") => ChatToolStatus::Running,
                Some("completed") => ChatToolStatus::Completed,
                Some("error") => ChatToolStatus::Error,
                _ => ChatToolStatus::Pending,
            };
            let summary = state
                .and_then(|state| state.get("input"))
                .and_then(tool_summary)
                .map(|summary| display_snippet(&summary))
                .filter(|summary| !summary.is_empty());
            Some(ChatToolActivity {
                id: id.to_owned(),
                name: display_snippet(name),
                status,
                summary,
            })
        })
        .take(MAX_ACTIVITY_ITEMS)
        .collect();
    (!tools.is_empty()).then_some(tools)
}

fn tool_summary(input: &Value) -> Option<String> {
    const KEYS: [&str; 8] = [
        "description",
        "command",
        "filePath",
        "path",
        "pattern",
        "url",
        "query",
        "prompt",
    ];
    KEYS.iter()
        .find_map(|key| input.get(key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// Reads `GET /permission` (1.x array) or `GET /api/session/:id/permission` (2.x `{data: [...]}`)
/// and keeps the requests that belong to one native session.
fn parse_permissions(body: &[u8], native: &str, now: Timestamp) -> Vec<ChatPermissionPrompt> {
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let entries = match &parsed {
        Value::Array(entries) => entries,
        Value::Object(map) => match map.get("data").and_then(Value::as_array) {
            Some(entries) => entries,
            None => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    entries
        .iter()
        .filter(|entry| {
            entry
                .get("sessionID")
                .or_else(|| entry.get("sessionId"))
                .and_then(Value::as_str)
                == Some(native)
        })
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            if id.is_empty() {
                return None;
            }
            let permission = entry
                .get("permission")
                .or_else(|| entry.get("action"))
                .or_else(|| entry.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("permission");
            let patterns = entry
                .get("patterns")
                .or_else(|| entry.get("resources"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .take(MAX_ACTIVITY_ITEMS)
                        .map(display_snippet)
                        .collect()
                })
                .unwrap_or_default();
            Some(ChatPermissionPrompt {
                id: id.to_owned(),
                permission: display_snippet(permission),
                patterns,
                created_at: now,
            })
        })
        .collect()
}

/// Reads `GET /session/status` (a map keyed by native session id) and returns the
/// retry for one session.
///
/// `Ok(None)` means the response is readable and the session is idle or busy;
/// `Err(())` means the body was not a status map and the caller must keep its previous
/// retry state.
fn parse_session_status_map(body: &[u8], native: &str) -> Result<Option<ChatRetryStatus>, ()> {
    let Value::Object(statuses) = serde_json::from_slice::<Value>(body).map_err(|_| ())? else {
        return Err(());
    };
    let Some(status) = statuses.get(native) else {
        return Ok(None);
    };
    let Some(status) = parse_session_status(status) else {
        return Ok(None);
    };
    Ok(retry_status(&status))
}

fn render_parts(parts: &[Value]) -> String {
    let mut text = String::new();
    for part in parts {
        if part.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let Some(value) = part.get("text").and_then(Value::as_str) else {
            continue;
        };
        if value.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(value);
    }
    let (text, _) = cap_text(&normalize_text(&text), MAX_MESSAGE_CHARS);
    text
}

enum AssistantOutcome {
    Text {
        id: String,
        text: String,
        created_at: Timestamp,
        truncated: bool,
        tools: Option<Vec<ChatToolActivity>>,
    },
    Empty,
    Failed(SpiritError),
}

fn parse_assistant_response(body: &[u8], now: Timestamp) -> AssistantOutcome {
    let Ok(document) = serde_json::from_slice::<Value>(body) else {
        return AssistantOutcome::Failed(engine_request_error(
            "the local engine returned an unreadable message",
        ));
    };
    if let Some(error) = document.get("error").filter(|error| !error.is_null()) {
        return AssistantOutcome::Failed(map_provider_error(error_status(error)));
    }
    let info = document.get("info").unwrap_or(&document);
    if let Some(error) = info.get("error").filter(|error| !error.is_null()) {
        return AssistantOutcome::Failed(map_provider_error(error_status(error)));
    }
    let parts = document.get("parts").and_then(Value::as_array);
    let text = parts.map(|parts| render_parts(parts)).unwrap_or_default();
    let tools = parts.and_then(|parts| parse_tool_parts(parts));
    if text.is_empty() && tools.is_none() {
        return AssistantOutcome::Empty;
    }
    let (text, truncated) = cap_text(&text, MAX_MESSAGE_CHARS);
    let id = info
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map_or_else(|| format!("assistant:{}", Ulid::generate()), str::to_owned);
    let created_at = info
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(Value::as_i64)
        .map_or(now, Timestamp::from_unix_millis);
    AssistantOutcome::Text {
        id,
        text,
        created_at,
        truncated,
        tools,
    }
}

fn parse_native_sessions(body: &[u8]) -> Vec<NativeSession> {
    let Ok(document) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Value::Array(entries) = document else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            if safe_native_id(id).is_err() {
                return None;
            }
            let title = entry
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Some(NativeSession {
                id: id.to_owned(),
                title,
            })
        })
        .collect()
}

fn page_messages(
    messages: Vec<ChatMessage>,
    query: &ChatLogQuery,
) -> Result<ChatLogPage, SpiritError> {
    let limit = query.limit();
    let offset = match query.cursor.as_deref() {
        Some(cursor) => cursor
            .parse::<usize>()
            .map_err(|_| SpiritError::invalid_input("cursor", "invalid log cursor"))?,
        None => 0,
    };
    if offset >= messages.len() {
        return Ok(ChatLogPage {
            messages: Vec::new(),
            next: None,
            truncated: false,
        });
    }
    let end = messages.len().saturating_sub(offset);
    let start = end.saturating_sub(limit);
    let page = messages[start..end].to_vec();
    let next = if start > 0 {
        Some((offset + page.len()).to_string())
    } else {
        None
    };
    Ok(ChatLogPage {
        messages: page,
        next,
        truncated: false,
    })
}

fn changed_messages(old: &[ChatMessage], new: &[ChatMessage]) -> Vec<ChatMessage> {
    new.iter()
        .filter(|message| {
            old.iter()
                .find(|existing| existing.id == message.id)
                .is_none_or(|existing| {
                    existing.text != message.text
                        || existing.streaming != message.streaming
                        || existing.tools != message.tools
                })
        })
        .cloned()
        .collect()
}

fn orchestrator_name(session: &ChatSessionId) -> Option<&str> {
    match session {
        ChatSessionId::Global => Some("global"),
        ChatSessionId::Project(name) => Some(name),
        ChatSessionId::Setup | ChatSessionId::Local => None,
    }
}

impl From<EndpointAccessWire> for ChatAccess {
    fn from(value: EndpointAccessWire) -> Self {
        match value {
            EndpointAccessWire::Owner => Self::Owner,
            EndpointAccessWire::ReadOnly => Self::ReadOnly,
        }
    }
}

/// Reduces StackSpirit's owner report to the display-only view.
///
/// Every value is redacted and capped by [`display_snippet`]. An empty or missing kind
/// becomes `unknown`, so an older or newer StackSpirit still yields a safe kind string.
fn chat_ownership_view(owner: &SessionOwnerWire) -> ChatOwnershipView {
    owner.display_view()
}

fn validate_start(input: &ChatStartInput) -> Result<(), SpiritError> {
    match (&input.session, input.location) {
        (ChatSessionId::Setup, ChatSessionLocation::Local) => {
            if input.project.is_some() {
                return Err(SpiritError::invalid_input(
                    "project",
                    "the setup session does not take a project",
                ));
            }
            Ok(())
        }
        (ChatSessionId::Setup, ChatSessionLocation::Server) => Err(chat_gated_error(
            "the setup assistant uses the bundled StackSpirit Engine on this Mac",
        )),
        (ChatSessionId::Local, ChatSessionLocation::Local) => {
            if input.project.is_some() {
                return Err(SpiritError::invalid_input(
                    "project",
                    "the local session does not take a project",
                ));
            }
            Ok(())
        }
        (ChatSessionId::Local, ChatSessionLocation::Server) => Err(chat_gated_error(
            "the local chat uses the bundled StackSpirit Engine on this Mac",
        )),
        (ChatSessionId::Global, ChatSessionLocation::Local) => {
            if input.project.is_some() {
                return Err(SpiritError::invalid_input(
                    "project",
                    "the global session does not take a project",
                ));
            }
            Ok(())
        }
        (ChatSessionId::Project(name), ChatSessionLocation::Local) => {
            validate_project_name(name)?;
            if let Some(project) = &input.project
                && project != name
            {
                return Err(SpiritError::invalid_input(
                    "project",
                    "the project name does not match the session",
                ));
            }
            Ok(())
        }
        (ChatSessionId::Global | ChatSessionId::Project(_), ChatSessionLocation::Server) => {
            Err(chat_gated_error(
                "server global/project chat needs StackSpirit 0.5's orchestrator endpoint; this transport does not open SSH",
            ))
        }
    }
}

fn validate_attach(session: &ChatSessionId) -> Result<(), SpiritError> {
    match session {
        ChatSessionId::Setup | ChatSessionId::Local | ChatSessionId::Global => Ok(()),
        ChatSessionId::Project(name) => validate_project_name(name),
    }
}

/// Maps an HTTP status to a safe typed error. It never includes a URL, port or body.
#[must_use]
pub fn map_http_status(status: u16) -> SpiritError {
    match status {
        401 | 403 => SpiritError::new(
            SpiritErrorCode::Auth,
            "engine_auth: the StackSpirit Engine rejected the request credential",
        )
        .with_hint("Re-pair or re-enter the engine credential and retry."),
        404 => session_lost_error(),
        409 => chat_busy_error(),
        429 => SpiritError::new(SpiritErrorCode::Limit, "The provider rate limit is active.")
            .retryable()
            .with_hint("Wait and retry the turn."),
        500..=599 => SpiritError::new(
            SpiritErrorCode::Engine,
            "The orchestrator failed the request.",
        )
        .retryable()
        .with_hint("Restart the engine or retry the turn."),
        _ => SpiritError::new(
            SpiritErrorCode::Engine,
            format!("the local engine returned HTTP {status}"),
        )
        .retryable()
        .with_hint("Restart the engine or retry the turn."),
    }
}

/// Maps a provider status carried inside an HTTP 200 response.
#[must_use]
pub fn map_provider_error(status: Option<u16>) -> SpiritError {
    match status {
        Some(401 | 403) => SpiritError::new(
            SpiritErrorCode::Auth,
            "engine_auth: the model provider rejected the credential",
        )
        .with_hint("Check the provider key in Settings → Engine."),
        Some(429) => SpiritError::new(SpiritErrorCode::Limit, "The provider rate limit is active.")
            .retryable()
            .with_hint("Wait and retry the turn."),
        _ => SpiritError::new(
            SpiritErrorCode::Engine,
            "provider_error: the model provider failed the turn",
        )
        .retryable()
        .with_hint("Retry the turn or choose another model."),
    }
}

fn engine_unavailable_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        "engine_unavailable: the StackSpirit Engine is not reachable",
    )
    .retryable()
    .with_hint("Restart StackSpirit Engine in Settings → Advanced and retry.")
}

fn engine_external_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        "engine_external: the setup assistant needs the bundled StackSpirit Engine",
    )
    .with_hint("Switch to the bundled engine in Settings → Advanced.")
}

fn engine_not_ready_error(detail: impl Into<String>) -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        format!("engine_not_ready: {}", detail.into()),
    )
    .retryable()
    .with_hint("Restart StackSpirit Engine in Settings → Advanced and retry.")
}

fn engine_request_error(detail: &str) -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        format!("the StackSpirit Engine failed the request: {detail}"),
    )
    .retryable()
}

fn no_model_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        "no_model: the bundled engine reports no free model and no provider key is configured",
    )
    .with_hint("Add a provider key or choose a model in Settings → Engine, then retry.")
}

fn model_selection_unavailable_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Engine,
        "model_selection_unavailable: this engine cannot switch models from chat",
    )
    .with_hint("Choose the model in Settings → Engine.")
}

fn chat_model_switch_gated_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Conflict,
        "chat_model_gated: an orchestrator owns its own model choice",
    )
    .with_hint("Change the model in the orchestrator's OpenCode config.")
}

fn chat_gated_error(detail: &str) -> SpiritError {
    SpiritError::new(SpiritErrorCode::Gate, format!("chat_gated: {detail}"))
        .with_hint("Server and project chat wait for StackSpirit 0.5's orchestrator endpoint.")
}

fn chat_not_started_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Conflict,
        "chat_not_started: start the conversation first",
    )
    .with_hint("Start or attach the conversation, then retry.")
}

fn chat_busy_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Conflict,
        "chat_busy: wait for the current reply or stop it",
    )
    .with_hint("Send one turn at a time.")
}

fn session_lost_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::NotFound,
        "session_lost: the orchestrator's app session was recreated",
    )
    .with_hint("For setup, start a new conversation. The old log stays in Sessions.")
}

fn model_unavailable_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::NotFound,
        "model_unavailable: the engine no longer offers the selected model",
    )
    .with_hint("Choose another model from the composer and retry.")
}

/// Drops the per-turn model and variant so the session default answers.
fn without_selection(body: &[u8]) -> Vec<u8> {
    let Ok(mut value) = serde_json::from_slice::<Value>(body) else {
        return body.to_vec();
    };
    if let Some(object) = value.as_object_mut() {
        object.remove("model");
        object.remove("variant");
    }
    serde_json::to_vec(&value).unwrap_or_else(|_| body.to_vec())
}

fn turn_timeout_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::RemoteTimeout,
        "turn_timeout: the turn did not finish in time",
    )
    .retryable()
    .with_hint("Stop the turn and retry.")
}

fn is_stream_lost(error: &SpiritError) -> bool {
    error.message.starts_with("stream_lost")
}

fn stream_lost_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::RemoteTimeout,
        "stream_lost: live updates stopped; reconnect to continue",
    )
    .retryable()
    .with_hint("Reattach the conversation to continue.")
}

fn stop_unconfirmed_error() -> SpiritError {
    SpiritError::new(
        SpiritErrorCode::Conflict,
        "stop_unconfirmed: the turn may still be running on the orchestrator",
    )
    .retryable()
    .with_hint("Check the OpenCode app; StackSpirit does not pretend the turn stopped.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_status_mapping_is_safe() {
        for status in [401, 403, 404, 409, 429, 500, 418] {
            let error = map_http_status(status);
            assert!(!error.message.contains("127.0.0.1"));
            assert!(!error.message.contains("http://"));
            assert!(!error.message.contains('/'));
        }
        assert_eq!(map_http_status(401).code, SpiritErrorCode::Auth);
        assert_eq!(map_http_status(404).code, SpiritErrorCode::NotFound);
        assert_eq!(map_http_status(409).code, SpiritErrorCode::Conflict);
        assert_eq!(map_http_status(429).code, SpiritErrorCode::Limit);
    }

    fn ts(minute: u32) -> Timestamp {
        Timestamp::parse(&format!("2026-12-03T10:{minute:02}:00.000Z")).expect("timestamp")
    }

    fn live_turn(n: u32, minute: u32) -> ChatMessage {
        ChatMessage::from_text(
            format!("live_{n}"),
            ChatRole::User,
            ChatMessageOrigin::User,
            &format!("turn {n}"),
            ts(minute),
        )
    }

    fn mirror_turn(n: u32, minute: u32) -> MirroredMessage {
        MirroredMessage {
            seq: Some(u64::from(n)),
            native_id: None,
            user: true,
            text: format!("turn {n}"),
            at: Some(ts(minute).to_string()),
        }
    }

    #[test]
    fn merge_mirrored_appends_newer_cross_surface_turns_once() {
        let live: Vec<ChatMessage> = (0..100).map(|n| live_turn(n, 0)).collect();
        let mut mirrored: Vec<MirroredMessage> = (94..100).map(|n| mirror_turn(n, 0)).collect();
        mirrored.extend((0..4).map(|n| {
            let mut item = mirror_turn(1000 + n, 5 + n);
            item.text = format!("antigravity {n}");
            item
        }));
        let merged = merge_mirrored(live, &mirrored);
        assert_eq!(merged.len(), 104);
        let texts: Vec<String> = merged.iter().map(ChatMessage::joined_text).collect();
        assert_eq!(texts.iter().filter(|t| *t == "turn 99").count(), 1);
        assert_eq!(texts.iter().filter(|t| *t == "turn 94").count(), 1);
        let tail: Vec<&str> = texts[100..].iter().map(String::as_str).collect();
        assert_eq!(
            tail,
            [
                "antigravity 0",
                "antigravity 1",
                "antigravity 2",
                "antigravity 3"
            ]
        );
    }

    #[test]
    fn merge_mirrored_keeps_older_mirrored_turns_above_short_live_log() {
        let live = vec![live_turn(5, 20), live_turn(6, 21)];
        let mirrored = vec![mirror_turn(1, 1), mirror_turn(2, 2), mirror_turn(5, 20)];
        let merged = merge_mirrored(live, &mirrored);
        let texts: Vec<String> = merged.iter().map(ChatMessage::joined_text).collect();
        assert_eq!(texts, ["turn 1", "turn 2", "turn 5", "turn 6"]);
    }

    #[test]
    fn parser_reads_both_log_shapes_and_skips_tool_parts() {
        let now = Timestamp::epoch();
        let body = br#"[
          {"info":{"id":"m1","role":"user","time":{"created":1000}},"parts":[{"type":"text","text":"Hi"}]},
          {"info":{"id":"m2","role":"assistant","time":{"created":2000}},"parts":[{"type":"tool","text":"{}"},{"type":"text","text":"Hello"}]},
          {"info":{"id":"m3","role":"assistant"},"parts":[]}
        ]"#;
        let messages = parse_log(body, now);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].joined_text(), "Hi");
        assert_eq!(messages[1].joined_text(), "Hello");
        assert_eq!(messages[0].origin, ChatMessageOrigin::User);
        assert_eq!(messages[1].origin, ChatMessageOrigin::Model);
    }

    #[test]
    fn assistant_response_error_in_200_is_typed_and_has_no_body_text() {
        let outcome = parse_assistant_response(
            br#"{"info":{"error":{"statusCode":401,"message":"Invalid API key"}}}"#,
            Timestamp::epoch(),
        );
        let AssistantOutcome::Failed(error) = outcome else {
            panic!("expected a typed failure");
        };
        assert_eq!(error.code, SpiritErrorCode::Auth);
        assert!(!error.message.contains("Invalid API key"));
        assert!(!error.message.contains('/'));
    }

    #[test]
    fn log_pages_move_backward_without_duplicates() {
        let now = Timestamp::epoch();
        let messages: Vec<ChatMessage> = (0..120)
            .map(|index| ChatMessage::user(format!("m{index}"), &format!("t{index}"), now))
            .collect();
        let first = page_messages(
            messages.clone(),
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .unwrap();
        assert_eq!(first.messages.len(), 50);
        assert_eq!(first.messages[0].id, "m70");
        assert_eq!(first.next.as_deref(), Some("50"));
        let second = page_messages(
            messages.clone(),
            &ChatLogQuery {
                cursor: first.next,
                limit: Some(50),
            },
        )
        .unwrap();
        assert_eq!(second.messages[0].id, "m20");
        assert_eq!(second.next.as_deref(), Some("100"));
        let third = page_messages(
            messages,
            &ChatLogQuery {
                cursor: second.next,
                limit: Some(50),
            },
        )
        .unwrap();
        assert_eq!(third.messages.len(), 20);
        assert_eq!(third.messages[0].id, "m0");
        assert!(third.next.is_none());
    }

    #[test]
    fn header_values_cannot_inject_a_newline() {
        let value = header_value(Path::new("/tmp/space\nInjected: yes"));
        assert!(!value.contains('\n'));
        assert!(value.contains("Injected: yes"));
    }

    #[test]
    fn native_ids_reject_path_characters() {
        assert!(safe_native_id("ses_abc-123").is_ok());
        assert!(safe_native_id("../escape").is_err());
        assert!(safe_native_id("ses/a").is_err());
        assert!(safe_native_id("").is_err());
    }

    #[test]
    fn status_map_reads_a_free_limit_retry_for_one_native_session() {
        let body = br#"{
          "ses_other": {"type": "retry", "attempt": 1, "message": "other", "next": 1},
          "ses_1": {"type": "retry", "attempt": 3, "message": "AI_APICallError: Free usage limit reached", "next": 1763673600000, "action": {"reason": "free_tier_limit", "title": "Free limit reached", "message": "Subscribe to OpenCode Go", "provider": "opencode"}}
        }"#;
        let retry = parse_session_status_map(body, "ses_1")
            .expect("readable status map")
            .expect("this session retries");
        assert_eq!(retry.attempt, 3);
        assert_eq!(retry.next, Some(1_763_673_600_000));
        let action = retry.action.expect("the free-tier action");
        assert_eq!(action.reason, "free_tier_limit");
        assert_eq!(action.title, "Free limit reached");
        assert_eq!(action.provider, "opencode");
        assert!(
            parse_session_status_map(body, "ses_missing")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_session_status_map(br#"{"ses_1": {"type": "idle"}}"#, "ses_1")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_session_status_map(b"not-json", "ses_1").is_err(),
            "an unreadable body must not clear a live retry"
        );
    }
    fn mirror_with(user: bool, text: &str, minute: u32) -> MirroredMessage {
        MirroredMessage {
            seq: None,
            native_id: None,
            user,
            text: text.to_owned(),
            at: Some(ts(minute).to_string()),
        }
    }

    #[test]
    fn merge_mirrored_orders_out_of_order_live_and_uses_stable_seq_ids() {
        let live = vec![live_turn(9, 30), live_turn(1, 2)];
        let mut m_mid = mirror_with(false, "from antigravity", 15);
        m_mid.seq = Some(7156);
        let mut m_old = mirror_with(true, "earlier home", 1);
        m_old.seq = Some(7100);
        let (merged, unseen) = merge_mirrored_split(live, &[m_mid, m_old]);
        let texts: Vec<String> = merged.iter().map(ChatMessage::joined_text).collect();
        assert_eq!(
            texts,
            ["earlier home", "turn 1", "from antigravity", "turn 9"]
        );
        assert_eq!(merged[0].id, "mirror_seq_7100");
        assert_eq!(merged[2].id, "mirror_seq_7156");
        assert_eq!(unseen.len(), 2);
    }

    #[test]
    fn parse_log_inherits_neighbor_timestamp_when_missing() {
        let now = Timestamp::from_unix_millis(9_000_000_000);
        let body = br#"[
          {"info":{"id":"m1","role":"user","time":{"created":1000}},"parts":[{"type":"text","text":"Old"}]},
          {"info":{"id":"m2","role":"assistant"},"parts":[{"type":"text","text":"Old reply"}]}
        ]"#;
        let messages = parse_log(body, now);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].created_at, Timestamp::from_unix_millis(1000));
    }

    #[test]
    fn merge_mirrored_split_returns_only_unseen_turns_in_order() {
        let live = vec![live_turn(1, 1), live_turn(2, 2)];
        let mirrored = vec![
            mirror_turn(1, 1),
            mirror_turn(2, 2),
            mirror_with(true, "from home 1", 5),
            mirror_with(false, "from home 2", 6),
        ];
        let (merged, unseen) = merge_mirrored_split(live, &mirrored);
        let texts: Vec<String> = unseen.iter().map(|m| m.text.join("\n")).collect();
        assert_eq!(texts, ["from home 1", "from home 2"]);
        assert_eq!(merged.len(), 4);
        let (_, none) = merge_mirrored_split(vec![live_turn(1, 1)], &[mirror_turn(1, 1)]);
        assert!(none.is_empty());
    }

    #[test]
    fn unseen_context_prompt_is_chronological_and_keeps_the_newest_turns() {
        let turns: Vec<ChatMessage> = (0..50)
            .map(|n| {
                ChatMessage::from_text(
                    format!("m{n}"),
                    if n % 2 == 0 {
                        ChatRole::User
                    } else {
                        ChatRole::Assistant
                    },
                    ChatMessageOrigin::User,
                    &format!("turn-{n:02}-end"),
                    ts(n % 60),
                )
            })
            .collect();
        let prompt = unseen_context_prompt(&turns);
        assert!(!prompt.contains("turn-09-end"), "oldest turns are capped");
        assert!(prompt.contains("turn-10-end"));
        assert!(prompt.contains("[User] turn-48-end"));
        assert!(prompt.contains("[Assistant] turn-49-end"));
        assert!(prompt.find("turn-10-end") < prompt.find("turn-49-end"));
        assert!(prompt.contains("without asking the user to repeat"));

        let long = ChatMessage::from_text(
            "long".to_owned(),
            ChatRole::User,
            ChatMessageOrigin::User,
            &"x".repeat(5_000),
            ts(0),
        );
        let prompt = unseen_context_prompt(&[long]);
        assert!(prompt.chars().count() < 3_000);
    }

    fn v2_log() -> &'static str {
        r#"[
          {"type":"user","id":"u1","time":{"created":1000}},
          {"type":"assistant","id":"a1","model":{"id":"big-pickle","providerID":"opencode"},
           "tokens":{"input":100,"output":40,"reasoning":10,"cache":{"read":300,"write":50}},
           "cost":0.002,
           "time":{"created":1000,"firstToken":1500,"streamed":3500,"completed":4000}},
          {"type":"assistant","id":"a2","model":{"id":"big-pickle","providerID":"opencode"},
           "tokens":{"input":200,"output":90,"reasoning":10,"cache":{"read":600,"write":0}},
           "cost":0.003,
           "time":{"created":4000,"firstToken":4200,"streamed":6200,"completed":6500}},
          {"type":"user","id":"u2","time":{"created":7000}},
          {"type":"assistant","id":"a3","model":{"id":"big-pickle","providerID":"opencode"},
           "time":{"created":7000}}
        ]"#
    }

    fn pickle(limit: Option<u64>) -> ChatModelView {
        ChatModelView {
            id: "opencode/big-pickle".to_owned(),
            label: "Big Pickle".to_owned(),
            provider: "opencode".to_owned(),
            tier: ChatModelTier::Included,
            context_tokens: limit,
            variants: None,
        }
    }

    #[test]
    fn usage_v2_counts_turns_steps_and_totals() {
        let usage = parse_usage(v2_log().as_bytes(), None).unwrap();
        assert_eq!(usage.turns, 2);
        // The pending third assistant item reported nothing, so it is not a step yet.
        assert_eq!(usage.steps, 2);
        assert_eq!(usage.input_tokens, Some(300));
        assert_eq!(usage.output_tokens, Some(130));
        assert_eq!(usage.reasoning_tokens, Some(20));
        assert_eq!(usage.cache_read_tokens, Some(900));
        assert_eq!(usage.cache_write_tokens, Some(50));
        assert_eq!(usage.total_tokens, Some(300 + 130 + 20 + 900 + 50));
        assert!((usage.cost_usd.unwrap() - 0.005).abs() < 1e-9);
        assert_eq!(usage.duration_ms, Some(3000 + 2500));
    }

    #[test]
    fn usage_v2_cache_hit_and_speed() {
        let usage = parse_usage(v2_log().as_bytes(), None).unwrap();
        // 900 / (300 + 900 + 50) = 72%.
        assert_eq!(usage.cache_hit_percent, Some(72.0));
        // (40+10) over 2.0s plus (90+10) over 2.0s: 150 tokens in 4s = 37.5 tok/s.
        assert_eq!(usage.tokens_per_second, Some(37.5));
    }

    #[test]
    fn usage_v2_context_uses_latest_reporting_step_and_model_limit() {
        let models = [pickle(Some(1_000_000))];
        let usage = parse_usage_with_models(v2_log().as_bytes(), &models, None).unwrap();
        // Latest reporting step: 200 + 90 + 10 + 600 + 0.
        assert_eq!(usage.context_tokens_used, Some(900));
        assert_eq!(usage.context_limit, Some(1_000_000));
        assert_eq!(usage.context_percent, Some(0.1));
        assert_eq!(usage.context_remaining, Some(999_100));
    }

    #[test]
    fn usage_multi_step_context_is_last_step_while_totals_sum() {
        let body = br#"[
          {"info":{"role":"user"},"parts":[]},
          {"info":{"role":"assistant"},"parts":[
            {"type":"step-finish","tokens":{"input":100,"output":10,"reasoning":0,"cache":{"read":0,"write":0}}},
            {"type":"step-finish","tokens":{"input":150,"output":20,"reasoning":0,"cache":{"read":0,"write":0}}}
          ]}
        ]"#;
        let usage = parse_usage(body, None).unwrap();
        assert_eq!(usage.context_tokens_used, Some(170));
        assert_eq!(usage.input_tokens, Some(250));
        assert_eq!(usage.output_tokens, Some(30));
        assert_eq!(usage.steps, 2);
    }

    #[test]
    fn usage_compaction_resets_pre_compaction_context() {
        let body = br#"[
          {"info":{"role":"user"},"parts":[]},
          {"info":{"role":"assistant"},"parts":[
            {"type":"step-finish","tokens":{"input":874306,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}
          ]},
          {"info":{"role":"user"},"parts":[{"type":"compaction"}]},
          {"info":{"role":"assistant","summary":true},"parts":[
            {"type":"step-finish","tokens":{"input":900000,"output":2000,"reasoning":0,"cache":{"read":0,"write":0}}}
          ]}
        ]"#;
        let usage = parse_usage(body, Some(1_048_576)).unwrap();
        assert_eq!(usage.context_tokens_used, None);
        assert_eq!(usage.context_percent, None);
        // Cumulative totals still count the summarizing call.
        assert_eq!(usage.input_tokens, Some(1_774_306));
        // A fresh post-compaction turn reports its own size.
        let after = br#"[
          {"info":{"role":"assistant"},"parts":[{"type":"step-finish","tokens":{"input":874306,"output":0}}]},
          {"info":{"role":"assistant","summary":true},"parts":[]},
          {"info":{"role":"user"},"parts":[]},
          {"info":{"role":"assistant"},"parts":[{"type":"step-finish","tokens":{"input":5000,"output":100}}]}
        ]"#;
        let usage = parse_usage(after, None).unwrap();
        assert_eq!(usage.context_tokens_used, Some(5100));
    }

    #[test]
    fn compact_estimate_uses_the_last_assistant_summary() {
        let user = ChatMessage::from_text(
            "u".to_owned(),
            ChatRole::User,
            ChatMessageOrigin::User,
            &"x".repeat(4000),
            ts(0),
        );
        let summary = ChatMessage::from_text(
            "a".to_owned(),
            ChatRole::Assistant,
            ChatMessageOrigin::User,
            &"y".repeat(400),
            ts(1),
        );
        assert_eq!(estimate_summary_tokens(&[user.clone(), summary]), 100);
        assert_eq!(estimate_summary_tokens(&[user]), 0);
    }

    #[test]
    fn telemetry_seeds_missing_context_reading() {
        let stored = crate::stackspirit::client::SessionTelemetry {
            context_used: Some(10_000),
            context_limit: Some(100_000),
            ..Default::default()
        };
        let seeded = seed_usage_from_telemetry(None, &stored).unwrap();
        assert_eq!(seeded.context_tokens_used, Some(10_000));
        assert_eq!(seeded.context_percent, Some(10.0));
    }

    #[test]
    fn usage_context_percent_caps_and_rounds() {
        let body = br#"[{"type":"assistant","tokens":{"input":500,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}]"#;
        let usage = parse_usage(body, Some(1_000)).unwrap();
        assert_eq!(usage.context_percent, Some(50.0));
        let usage = parse_usage(body, Some(400)).unwrap();
        assert_eq!(usage.context_percent, Some(100.0));
        assert_eq!(usage.context_remaining, Some(0));
        let usage = parse_usage(body, None).unwrap();
        assert_eq!(usage.context_limit, None);
        assert_eq!(usage.context_percent, None);
        assert_eq!(usage.context_remaining, None);
    }

    #[test]
    fn usage_model_limit_beats_fallback_and_unknown_model_falls_back() {
        let known = [pickle(Some(200_000))];
        let usage = parse_usage_with_models(v2_log().as_bytes(), &known, Some(5)).unwrap();
        assert_eq!(usage.context_limit, Some(200_000));
        let other = [ChatModelView {
            id: "anthropic/claude".to_owned(),
            provider: "anthropic".to_owned(),
            ..pickle(Some(1))
        }];
        let usage = parse_usage_with_models(v2_log().as_bytes(), &other, Some(128_000)).unwrap();
        assert_eq!(usage.context_limit, Some(128_000));
        let usage = parse_usage_with_models(v2_log().as_bytes(), &other, None).unwrap();
        assert_eq!(usage.context_limit, None);
    }

    #[test]
    fn usage_v1_info_tokens() {
        let body = br#"[
          {"info":{"role":"user"},"parts":[]},
          {"info":{"role":"assistant","modelID":"big-pickle","providerID":"opencode",
                   "cost":0.01,
                   "tokens":{"input":10,"output":20,"reasoning":5,"cache":{"read":30,"write":5}},
                   "time":{"created":1000,"completed":3000}},"parts":[]}
        ]"#;
        let models = [pickle(Some(1_000))];
        let usage = parse_usage_with_models(body, &models, None).unwrap();
        assert_eq!(usage.turns, 1);
        assert_eq!(usage.steps, 1);
        assert_eq!(usage.total_tokens, Some(70));
        assert_eq!(usage.cache_hit_percent, Some(66.7));
        // 1.x has no first-token time: 25 generated tokens over the 2s message.
        assert_eq!(usage.tokens_per_second, Some(12.5));
        assert_eq!(usage.context_tokens_used, Some(70));
        assert_eq!(usage.context_limit, Some(1_000));
        assert_eq!(usage.context_percent, Some(7.0));
    }

    #[test]
    fn usage_v1_step_finish_parts_count_as_steps_without_double_counting() {
        let body = br#"[
          {"info":{"role":"user"},"parts":[]},
          {"info":{"role":"assistant","tokens":{"input":999,"output":999,"cache":{"read":0,"write":0}}},
           "parts":[
             {"type":"step-finish","cost":0.1,"tokens":{"input":10,"output":4,"reasoning":0,"cache":{"read":0,"write":0}}},
             {"type":"step-finish","cost":0.2,"tokens":{"input":12,"output":6,"reasoning":0,"cache":{"read":10,"write":0}}}
           ]}
        ]"#;
        let usage = parse_usage(body, None).unwrap();
        assert_eq!(usage.steps, 2);
        assert_eq!(usage.input_tokens, Some(22));
        assert_eq!(usage.output_tokens, Some(10));
        assert_eq!(usage.total_tokens, Some(42));
        assert!((usage.cost_usd.unwrap() - 0.3).abs() < 1e-9);
        // No timing was reported: speed and duration stay unknown, never zero.
        assert_eq!(usage.tokens_per_second, None);
        assert_eq!(usage.duration_ms, None);
    }

    #[test]
    fn usage_without_reports_is_none_and_unreported_stays_null() {
        assert!(parse_usage(b"not json", None).is_none());
        assert!(parse_usage(br#"[{"type":"user"}]"#, None).is_none());
        let body = br#"[{"type":"assistant","tokens":{"input":5,"output":1}}]"#;
        let usage = parse_usage(body, None).unwrap();
        assert_eq!(usage.cache_read_tokens, None);
        assert_eq!(usage.cache_write_tokens, None);
        assert_eq!(usage.reasoning_tokens, None);
        assert_eq!(usage.cache_hit_percent, None);
        assert_eq!(usage.total_tokens, Some(6));
        assert_eq!(usage.steps, 1);
    }

    #[test]
    fn usage_view_deserializes_older_payloads() {
        let old = r#"{"context_tokens_used":1,"context_limit":2,"input_tokens":3,
            "output_tokens":4,"cache_read_tokens":5,"turns":6,"cost_usd":null}"#;
        let usage: ChatUsageView = serde_json::from_str(old).unwrap();
        assert_eq!(usage.turns, 6);
        assert_eq!(usage.steps, 0);
        assert_eq!(usage.tokens_per_second, None);
    }
}
