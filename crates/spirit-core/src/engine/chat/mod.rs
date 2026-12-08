//! Orchestrator chat for the bundled StackSpirit Engine.
//!
//! This module implements the local half of `docs/ORCHESTRATOR-CHAT.md`: the safe
//! §4 DTOs, the private v1 HTTP/SSE transport, the revisioned event pump and the typed
//! §6 error map. It never spawns an engine, never reads a provider key and never exposes
//! an endpoint URL, port, workspace or native session id to a serialized chat value.

pub mod acp_adapter;
pub mod adapter;
pub mod diag;
pub mod endpoint;
pub mod harness;
pub mod home;
pub mod local;
pub mod model;
pub mod pump;
pub mod router;
pub mod selection;
pub mod sse;
pub mod surface;
pub mod writer;

pub use acp_adapter::AcpChatAdapter;
pub use adapter::{
    DenyPermissionPolicy, HarnessAbort, HarnessAccepted, HarnessChatAdapter, HarnessEvent,
    HarnessNativeId, HarnessPermissionBroker, HarnessPermissionDecision, HarnessPermissionGate,
    HarnessPermissionPolicy, HarnessPermissionRequest, HarnessSession, HarnessStart, HarnessTurn,
};
pub use endpoint::{
    ChatEndpointResolver, ConnectedAgentCell, ConnectedAgentNode, MirroredMessage, NodeLocality,
    ResolvedEndpoint, StackspiritEndpointResolver, classify_node_locality,
};
pub use harness::{HarnessChatGate, dry_run, gate_for_manifest, preflight, preflight_with};
pub use home::{
    HOME_BRIDGE_TOKEN_HEADER, HomeBridgeAttach, HomeBridgeEndpoint, HomeBridgeError,
    SharedHomeBridge,
};
pub use local::{
    ChatEngine, ChatOrchestratorProvisioner, ChatTransport, KnownOrchestratorSession,
    LocalChatProvider, NativeSession, map_http_status, map_provider_error,
};
pub use model::{
    ChatAccess, ChatActivity, ChatAttachment, ChatCloseReason, ChatEvent, ChatLogPage,
    ChatLogQuery, ChatMessage, ChatMessageOrigin, ChatModelTier, ChatModelView, ChatOwnershipView,
    ChatPermissionDecision, ChatPermissionPrompt, ChatRetryAction, ChatRetryStatus, ChatRole,
    ChatSendInput, ChatSendReceipt, ChatSessionId, ChatSessionLocation, ChatSessionState,
    ChatSessionView, ChatStartInput, ChatToolActivity, ChatToolStatus, ChatTurnError,
    ChatTurnModel, ChatUsageView, ChatWriterReason, ChatWriterState, ChatWriterView,
    DEFAULT_LOG_LIMIT, MAX_ACTIVITY_CHARS, MAX_ACTIVITY_ITEMS, MAX_ATTACHMENT_URL_BYTES,
    MAX_ATTACHMENTS, MAX_LOG_LIMIT, MAX_MESSAGE_CHARS, MAX_USER_MESSAGE_CHARS, cap_text,
    display_snippet, normalize_text, paragraphs, validate_attachments, validate_project_name,
    validate_user_text, validate_variant,
};
pub use pump::{
    ApplyOutcome, ChatEventApplier, ChatEventBus, Mapped, SseEventMapper, retry_status,
};
pub use router::{HarnessChatProvider, HarnessPermissionOutcome};
pub use selection::{
    CHAT_PREFERENCES_VERSION, ChatHarnessCapture, ChatPreferences, ChatPreferencesSource,
    ChatPreferencesStore, ChatSettingsError, JsonChatPreferences,
};
pub use sse::{
    EngineEvent, EngineMessageUpdate, EnginePartUpdate, EngineRetryAction, EngineSessionStatus,
    STREAM_UNPROVEN_REASON, SseFrame, SseParser, StreamSupport, parse_engine_event,
    parse_session_status,
};
pub use surface::SurfaceIdentity;
pub use writer::{ChatWriter, ChatWriterConfig, ChatWriterError, WriterTarget};
