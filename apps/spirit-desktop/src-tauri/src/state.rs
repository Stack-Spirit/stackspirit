//! Process-wide app state. All remote work is delegated to `spirit-core`; this module
//! only owns paths, the active client, the one host connection, the shared engine
//! handles and the one chat service.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use spirit_core::SpiritCore;
use spirit_core::connection::ConnectionManager;
use spirit_core::engine::chat::{
    AcpChatAdapter, ChatEngine, ChatModelTier, ChatModelView, ChatPreferencesSource,
    ChatPreferencesStore, ChatSessionId, ChatWriterConfig, ConnectedAgentCell, ConnectedAgentNode,
    HarnessChatProvider, JsonChatPreferences, LocalChatProvider, StackspiritEndpointResolver,
    StreamSupport,
};
use spirit_core::engine::process::providers::provider_rank;
use spirit_core::engine::{
    EngineChoice, EnginePreferences, EnginePreferencesStore, EngineRuntime, EngineState,
    EngineStatus, EngineSupervisor, EngineSupervisorConfig, GateFeatureFlags, GateSnapshot,
    HostGateCache, JsonEnginePreferences, Keychain, ModelAccess, ModelCatalog, ModelChoice,
    PrivateEngineTree, PrivateKeyStore, ProcessEngineRuntime, bundled_catalog,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::harnesses::{
    AcpLaunchSpec, HarnessManifest, HarnessProtocol, HarnessRegistry, HarnessSurface,
};
use spirit_core::host::{HostProfile, HostStore, JsonHostStore};
use spirit_core::service::KeyStatus;
use spirit_core::ssh::{CommandRunner, SshOptions, SystemCommandRunner};
use spirit_core::stackspirit::{
    CommandLocalAgent, LocalAgentClient, SshStackspiritClient, StackspiritClient,
};
use spirit_core::time::Timestamp;
use tokio::sync::{Mutex as AsyncMutex, broadcast};

use crate::error::CommandResult;

/// True only in the D5 build, which ships the ASIF export/import actions.
pub(crate) const ASIF_ACTIONS_ENABLED: bool = cfg!(feature = "d5");

/// True in the D6 build, which ships the local-orchestrator actions.
///
/// This is the build capability only. The published flag is still derived from the
/// three-part enable rule in `spirit-core`: the flag is on exactly when the
/// `LocalOrchestratorGate` is `Ready` **and** the local agent is `connected`.
pub(crate) const LOCAL_ORCHESTRATOR_ACTIONS_ENABLED: bool = true;

/// The total graceful release budget for writer attach children at app exit.
///
/// `docs/SESSION-TAKEOVER.md` §2.6 caps the whole exit release at three seconds; a
/// child that misses that budget is reaped by `ChatWriter`'s non-blocking `Drop`.
const CHAT_WRITER_SHUTDOWN_BUDGET: Duration = Duration::from_secs(3);

/// The total budget for one focus/resume writer check.
///
/// The watcher polls every 15 s; a focus or resume re-verifies immediately so a lease
/// that went stale during sleep flips read-only before the next send.
const CHAT_WRITER_CHECK_BUDGET: Duration = Duration::from_secs(5);

/// The feature flags this build advertises. D5 flips the ASIF switch; the D6 build
/// flips the local-orchestrator switch only for a `Ready` gate and a connected agent.
pub(crate) fn build_gate_features() -> GateFeatureFlags {
    GateFeatureFlags {
        asif_actions: ASIF_ACTIONS_ENABLED,
        local_orchestrator_actions: LOCAL_ORCHESTRATOR_ACTIONS_ENABLED,
    }
}

/// Applies the build feature flags to a gate snapshot from any command path.
///
/// The D4 probe deliberately reports conservative defaults. The D5 host overlays this
/// build's flags at the command boundary so the renderer sees the real build capability
/// without weakening the probe: a waiting, incompatible, unreachable, or partial gate
/// still disables its missing action.
pub(crate) fn with_build_gate_features(mut snapshot: GateSnapshot) -> GateSnapshot {
    snapshot.features = build_gate_features();
    snapshot
}

/// The gate snapshot shown before any probe. It carries the build flags but no
/// capability claim.
pub(crate) fn default_gate_snapshot() -> GateSnapshot {
    with_build_gate_features(GateSnapshot::default())
}

/// The engine boundary shared by the existing engine commands and the chat adapter.
///
/// Both paths hold clones of the same handles, so chat resolves the one supervisor,
/// runtime, catalog and preferences store and never starts a second engine.
#[derive(Clone)]
struct EngineHost {
    core: Arc<AsyncMutex<SpiritCore>>,
    runtime: Arc<dyn EngineRuntime>,
    catalog: ModelCatalog,
    preferences: Arc<dyn EnginePreferencesStore>,
    /// Provider names with a stored key. Never a key value.
    keychain: Arc<dyn Keychain>,
}

impl EngineHost {
    fn load_preferences(&self) -> EnginePreferences {
        self.preferences.load().unwrap_or_default()
    }

    fn save_preferences(&self, preferences: &EnginePreferences) -> CommandResult<()> {
        self.preferences
            .save(preferences)
            .map_err(|error| error.with_hint("The engine selection was not saved locally."))
    }

    /// Starts the bundled engine on first run and restores the saved model when the
    /// runtime still reports it. An external choice is never started by this app.
    async fn ensure_setup(&self) -> EngineStatus {
        {
            let mut core = self.core.lock().await;
            let status = core.engine_status();
            if matches!(status.choice, EngineChoice::Bundled) {
                if matches!(status.state, EngineState::NotConfigured) {
                    core.start_engine().await;
                } else if matches!(status.state, EngineState::Ready)
                    && let Some(port) = status.port
                {
                    let info = spirit_core::engine::EngineRuntimeInfo {
                        pid: None,
                        port,
                        version: status.version.clone(),
                        binary_path: status.binary_path.clone(),
                    };
                    if self.runtime.probe_health(&info).await.is_err() {
                        core.restart_engine().await;
                    }
                }
            }
        }
        self.apply_saved_model().await;
        let status = self.core.lock().await.engine_status();
        self.status_with_preferences(status)
    }

    /// Reuses [`Self::ensure_setup`], then starts a stopped or failed bundled engine
    /// once, matching the chat table in `docs/ORCHESTRATOR-CHAT.md` §2.1.4.
    async fn ensure_chat_ready(&self) -> EngineStatus {
        let status = self.ensure_setup().await;
        if matches!(status.choice, EngineChoice::Bundled)
            && matches!(
                status.state,
                EngineState::Stopped | EngineState::Degraded { .. } | EngineState::Failed { .. }
            )
        {
            let status = self.core.lock().await.restart_engine().await;
            self.apply_saved_model().await;
            return self.status_with_preferences(status);
        }
        status
    }

    /// Re-applies the saved model id only when the runtime verifies it as usable. A
    /// currently selected model is re-verified too; a model the engine no longer
    /// reports is left unselected, and no replacement is selected here.
    async fn apply_saved_model(&self) {
        let status = self.core.lock().await.engine_status();
        if !matches!(status.state, EngineState::Ready) {
            return;
        }
        let models = self.usable_chat_models(&status).await;
        let current_selected_is_live = status
            .selected_model
            .as_ref()
            .is_some_and(|selected| models.iter().any(|(view, _)| view.id == selected.id));
        if current_selected_is_live {
            return;
        }
        let preferences = self.load_preferences();
        let Some(model_id) = preferences.selected_model_id else {
            return;
        };
        if let Some((_, choice)) = models.into_iter().find(|(view, _)| view.id == model_id) {
            self.core.lock().await.select_model(choice);
        }
    }

    /// Adds the persisted local first-run flag to an engine status reply.
    fn status_with_preferences(&self, mut status: EngineStatus) -> EngineStatus {
        status.onboarding_complete = self.load_preferences().onboarding_complete;
        status
    }

    /// Returns the build-time catalog entries the running engine actually reports.
    async fn verified_models(&self, status: &EngineStatus) -> Vec<ModelChoice> {
        if !matches!(status.state, EngineState::Ready) {
            return Vec::new();
        }
        let Some(port) = status.port else {
            return Vec::new();
        };
        let runtime_models = self.runtime.models(port).await.unwrap_or_default();
        self.catalog
            .verify_runtime(&runtime_models, Timestamp::now())
            .models
    }

    /// Returns the models chat can use right now: verified free runtime models plus
    /// runtime models whose provider has a stored BYOK key. Order is the runtime's.
    async fn usable_chat_models(&self, status: &EngineStatus) -> Vec<(ChatModelView, ModelChoice)> {
        if !matches!(status.state, EngineState::Ready) {
            return Vec::new();
        }
        let Some(port) = status.port else {
            return Vec::new();
        };
        let runtime_models = self.runtime.models(port).await.unwrap_or_default();
        let configured = self.keychain.list().unwrap_or_default();
        let verified_at = Timestamp::now();
        let mut usable = Vec::new();
        for runtime in runtime_models {
            let tier = if runtime.free {
                ChatModelTier::Included
            } else if configured
                .iter()
                .any(|provider| provider == &runtime.provider)
                || (runtime.provider != "opencode"
                    && status
                        .providers
                        .iter()
                        .any(|provider| provider.connected && provider.id == runtime.provider))
            {
                // A stored key, or a non-`opencode` provider the engine reports as
                // connected (for example through an environment variable).
                ChatModelTier::Byok
            } else {
                continue;
            };
            let catalog = self
                .catalog
                .entries
                .iter()
                .find(|entry| entry.id == runtime.id);
            let label = catalog
                .map(|entry| entry.label.clone())
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| runtime.label.clone());
            let label = if label.is_empty() {
                runtime.id.clone()
            } else {
                label
            };
            let context_tokens = runtime
                .context_tokens
                .or_else(|| catalog.and_then(|entry| entry.context_tokens));
            let access = if tier == ChatModelTier::Included {
                ModelAccess::Included
            } else {
                ModelAccess::Byok
            };
            let view = ChatModelView {
                id: runtime.id.clone(),
                label,
                provider: runtime.provider.clone(),
                tier,
                context_tokens,
                variants: (!runtime.variants.is_empty()).then(|| runtime.variants.clone()),
            };
            let choice = ModelChoice {
                id: runtime.id,
                label: view.label.clone(),
                provider: runtime.provider,
                access,
                context_tokens,
                notes: catalog.map(|entry| entry.notes.clone()).unwrap_or_default(),
                verified_at: Some(verified_at),
            };
            usable.push((view, choice));
        }
        // Deterministic order: included models first, then BYOK models by popular
        // provider rank, provider id and label/id.
        usable.sort_by(|(left, _), (right, _)| {
            let tier_rank = |tier: ChatModelTier| u8::from(tier != ChatModelTier::Included);
            tier_rank(left.tier)
                .cmp(&tier_rank(right.tier))
                .then_with(|| provider_rank(&left.provider).cmp(&provider_rank(&right.provider)))
                .then_with(|| left.provider.cmp(&right.provider))
                .then_with(|| left.label.cmp(&right.label))
                .then_with(|| left.id.cmp(&right.id))
        });
        usable
    }

    /// Selects a model for the setup assistant and optionally persists the choice.
    async fn select_chat_model(
        &self,
        model_id: &str,
        persist: bool,
    ) -> Result<ChatModelView, SpiritError> {
        let status = self.core.lock().await.engine_status();
        if matches!(status.choice, EngineChoice::External { .. }) {
            return Err(SpiritError::new(
                SpiritErrorCode::Conflict,
                "an external harness manages its own models",
            )
            .with_hint("Switch to the bundled engine before choosing a model."));
        }
        if !matches!(status.state, EngineState::Ready) {
            return Err(SpiritError::new(
                SpiritErrorCode::Conflict,
                "start the StackSpirit Engine before choosing a model",
            )
            .with_hint("Restart the engine and retry."));
        }
        let selected = self
            .usable_chat_models(&status)
            .await
            .into_iter()
            .find(|(view, _)| view.id == model_id)
            .ok_or_else(|| {
                SpiritError::new(
                    SpiritErrorCode::NotFound,
                    "that model is not available in this engine build",
                )
                .with_hint("Choose a model from the list or add a provider key.")
            })?;
        let (view, choice) = selected;
        self.core.lock().await.select_model(choice);
        if persist {
            let mut preferences = self.load_preferences();
            preferences.selected_model_id = Some(view.id.clone());
            preferences.onboarding_complete = true;
            self.save_preferences(&preferences)?;
        }
        Ok(view)
    }
}

/// The last observed model state, used when the core lock is briefly busy.
#[derive(Default)]
struct ChatModelCache {
    selected_model: Option<ChatModelView>,
    available_models: Vec<ChatModelView>,
}

fn chat_model_view(model: &ModelChoice) -> ChatModelView {
    ChatModelView {
        id: model.id.clone(),
        label: model.label.clone(),
        provider: model.provider.clone(),
        tier: if model.access == ModelAccess::Included {
            ChatModelTier::Included
        } else {
            ChatModelTier::Byok
        },
        context_tokens: model.context_tokens,
        variants: None,
    }
}

/// The desktop [`ChatEngine`] adapter over the shared [`EngineHost`].
///
/// Chat asks this adapter for the bundled engine; the adapter reuses the existing
/// `ensure_engine_setup` semantics and never spawns a process itself. The status and
/// selected model are core-only and are never serialized into a chat DTO.
struct DesktopChatEngine {
    engine: EngineHost,
    cache: Mutex<ChatModelCache>,
}

impl DesktopChatEngine {
    fn new(engine: EngineHost) -> Self {
        Self {
            engine,
            cache: Mutex::new(ChatModelCache::default()),
        }
    }

    fn remember(&self, selected: Option<ChatModelView>, available: Vec<ChatModelView>) {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.selected_model = selected;
        cache.available_models = available;
    }

    /// Re-reads the usable models from a ready engine so the chat model list reflects a
    /// key that was just connected or removed. It never starts the engine.
    async fn refresh_models(&self) {
        let status = self.engine.core.lock().await.engine_status();
        if !matches!(status.state, EngineState::Ready) || status.port.is_none() {
            self.remember(None, Vec::new());
            return;
        }
        let usable = self.engine.usable_chat_models(&status).await;
        let selected = status.selected_model.as_ref().map(chat_model_view);
        self.remember(selected, usable.into_iter().map(|(view, _)| view).collect());
    }

    fn cached(&self) -> std::sync::MutexGuard<'_, ChatModelCache> {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ChatEngine for DesktopChatEngine {
    fn ensure_ready<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<u16, SpiritError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let status = self.engine.ensure_chat_ready().await;
            if matches!(status.choice, EngineChoice::External { .. }) {
                self.remember(None, Vec::new());
                return Err(SpiritError::new(
                    SpiritErrorCode::Engine,
                    "engine_external: the setup assistant needs the bundled StackSpirit Engine",
                )
                .with_hint("Switch to the bundled engine in Settings → Advanced."));
            }
            if matches!(status.state, EngineState::Ready)
                && let Some(port) = status.port
            {
                // An unsaved first run defaults to the first verified free runtime model.
                // The choice is in-memory: only an explicit chat.setModel persists it.
                let usable = self.engine.usable_chat_models(&status).await;
                let mut selected = status.selected_model.as_ref().map(chat_model_view);
                if selected.is_none()
                    && let Some((view, choice)) = usable
                        .iter()
                        .find(|(view, _)| view.tier == ChatModelTier::Included)
                        .or_else(|| {
                            usable
                                .iter()
                                .find(|(view, _)| view.tier == ChatModelTier::Byok)
                        })
                        .cloned()
                {
                    self.engine.core.lock().await.select_model(choice);
                    selected = Some(view);
                }
                let available = usable.into_iter().map(|(view, _)| view).collect();
                self.remember(selected, available);
                return Ok(port);
            }
            self.remember(None, Vec::new());
            Err(SpiritError::new(
                SpiritErrorCode::Engine,
                "engine_not_ready: the StackSpirit Engine is not ready",
            )
            .retryable()
            .with_hint("Restart StackSpirit Engine in Settings → Advanced and retry."))
        })
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        match self.engine.core.try_lock() {
            Ok(core) => core
                .engine_status()
                .selected_model
                .as_ref()
                .map(chat_model_view),
            Err(_) => self.cached().selected_model.clone(),
        }
    }

    fn available_models(&self) -> Vec<ChatModelView> {
        self.cached().available_models.clone()
    }

    fn select_model<'life0, 'life1, 'async_trait>(
        &'life0 self,
        model_id: &'life1 str,
        persist: bool,
    ) -> Pin<Box<dyn Future<Output = Result<ChatModelView, SpiritError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let view = self.engine.select_chat_model(model_id, persist).await?;
            {
                let mut cache = self
                    .cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                cache.selected_model = Some(view.clone());
                if !cache
                    .available_models
                    .iter()
                    .any(|model| model.id == view.id)
                {
                    cache.available_models.push(view.clone());
                }
            }
            Ok(view)
        })
    }

    fn status(&self) -> EngineStatus {
        // A busy core lock falls back to the default bundled status; the following
        // `ensure_ready` re-reads the real choice before any engine action.
        match self.engine.core.try_lock() {
            Ok(core) => core.engine_status(),
            Err(_) => EngineStatus::default(),
        }
    }
}

/// Everything a Tauri command may touch.
/// The active StackSpirit client, shared with the chat provider's telemetry sink.
type ClientSlot = Arc<Mutex<Option<Arc<dyn StackspiritClient>>>>;

/// Best-effort DB telemetry through whichever client is connected right now; a no-op while
/// disconnected. Never takes a surface lease.
struct DesktopTelemetrySink {
    client: ClientSlot,
}

impl DesktopTelemetrySink {
    fn current(&self) -> Option<Arc<dyn StackspiritClient>> {
        self.client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[async_trait::async_trait]
impl spirit_core::engine::chat::local::SessionTelemetrySink for DesktopTelemetrySink {
    async fn push(
        &self,
        session_id: &str,
        telemetry: &spirit_core::stackspirit::client::SessionTelemetry,
    ) {
        if let Some(client) = self.current() {
            let _ = client.session_telemetry_set(session_id, telemetry).await;
        }
    }

    async fn read(
        &self,
        session_id: &str,
    ) -> Option<spirit_core::stackspirit::client::SessionTelemetry> {
        self.current()?
            .session_telemetry_get(session_id)
            .await
            .ok()
            .flatten()
    }
}

pub struct AppState {
    core: Arc<AsyncMutex<SpiritCore>>,
    hosts: Arc<dyn HostStore>,
    known_hosts: PathBuf,
    /// App-private directory for keys StackSpirit creates and owns.
    app_keys_dir: PathBuf,
    runner: Arc<dyn CommandRunner>,
    client: ClientSlot,
    active_host: Mutex<Option<HostProfile>>,
    engine: EngineHost,
    engine_keychain: Arc<dyn Keychain>,
    chat: Arc<LocalChatProvider>,
    /// The local agent node the chat resolver and writers classify co-location against.
    /// Refreshed from the local agent status; empty unless that agent is connected.
    connected_agent: ConnectedAgentCell,
    /// The setup chat router; it wraps the OpenCode provider and an optional ACP adapter.
    chat_harness: Arc<HarnessChatProvider>,
    /// The versioned `chat.json` default-harness store.
    chat_preferences: Arc<dyn ChatPreferencesStore>,
    /// The harness registry the default is resolved against.
    chat_registry: Arc<HarnessRegistry>,
    chat_engine: Arc<DesktopChatEngine>,
    /// The private Setup workspace an ACP harness child starts in. Never sent to the UI.
    setup_workspace: PathBuf,
    /// Set once the harness router's exit shutdown has been requested.
    harness_shutdown: std::sync::atomic::AtomicBool,
    /// Chat sessions where this process may hold a StackSpirit writer lease. The set holds only
    /// routing keys, never a token, surface id, endpoint or native session id, so the
    /// exit hook can release each child without exposing lease identity.
    chat_writers: Mutex<HashSet<ChatSessionId>>,
    /// Last verification result per provider, so `key_status` does not report a key
    /// that failed verification as plain `saved`. Cleared when the key changes.
    key_verdicts: Mutex<HashMap<String, KeyStatus>>,
    local_agent: Arc<dyn LocalAgentClient>,
    gate_cache: HostGateCache,
    connection: ConnectionManager,
}

impl AppState {
    /// Builds the state under the OS app-data directory and returns the event receiver
    /// that must be installed before the first command runs.
    pub fn new(
        app_data_dir: PathBuf,
    ) -> CommandResult<(
        Self,
        broadcast::Receiver<spirit_core::connection::SpiritEvent>,
    )> {
        std::fs::create_dir_all(&app_data_dir).map_err(|error| {
            SpiritError::io("creating the StackSpirit app-data directory", &error)
        })?;

        let host_store = Arc::new(JsonHostStore::new(app_data_dir.join("hosts.json")));
        let hosts: Arc<dyn HostStore> = host_store;
        let known_hosts = app_data_dir.join("known_hosts");
        let app_keys_dir = app_data_dir.join("ssh-keys");

        // Provider keys live in a 0600 JSON file inside the 0700 engine state directory,
        // like OpenCode's own credential file. No macOS Keychain dialog ever appears.
        let keychain: Arc<dyn Keychain> = Arc::new(PrivateKeyStore::new(
            app_data_dir
                .join("engine")
                .join("state")
                .join("provider-keys.json"),
        ));

        // The Mac-side agent is always local: it runs `stackspirit agent ...` with the local
        // command runner and never over SSH.
        let local_agent: Arc<dyn LocalAgentClient> =
            Arc::new(CommandLocalAgent::new(Arc::new(SystemCommandRunner)));

        // The bundled choice resolves only the sidecar next to the application binary or
        // in its resource directory. It never consults PATH. Stored BYOK keys are read
        // from the same keychain and passed to the child through its ephemeral env only.
        // The private XDG tree keeps chat and models away from the owner's own OpenCode
        // state (`docs/ORCHESTRATOR-CHAT.md` §2.1.3).
        let runtime: Arc<dyn EngineRuntime> = Arc::new(
            ProcessEngineRuntime::for_current_exe()
                .with_key_source(keychain.clone())
                .with_private_state(app_data_dir.clone()),
        );
        let supervisor = EngineSupervisor::new(runtime.clone(), EngineSupervisorConfig::default());
        let preferences: Arc<dyn EnginePreferencesStore> =
            Arc::new(JsonEnginePreferences::new(app_data_dir.join("engine.json")));
        let saved = preferences.load().unwrap_or_default();
        // The core shares the indexed OS keychain so its connect/disconnect path and the
        // sidecar's key source read and write the same entries.
        let mut core = SpiritCore::new(hosts.clone(), supervisor).with_keychain(keychain.clone());
        core.select_engine(saved.choice.clone());
        core.set_gates(default_gate_snapshot());
        let events = core.subscribe();
        let connection = core.connection().clone();
        let core = Arc::new(AsyncMutex::new(core));

        let engine = EngineHost {
            core: core.clone(),
            runtime,
            catalog: bundled_catalog(),
            preferences,
            keychain: keychain.clone(),
        };

        // The chat provider shares the engine host and uses the setup workspace the
        // private tree creates; it never spawns an engine and never receives a key.
        let setup_workspace = PrivateEngineTree::prepare(&app_data_dir)?.setup_workspace;
        let chat_engine = Arc::new(DesktopChatEngine::new(engine.clone()));
        // The resolver and the writers share one live slot for the local agent node, so a
        // connect, reconnect or disconnect reaches sessions that are already open.
        let connected_agent = ConnectedAgentCell::default();
        let client: ClientSlot = Arc::new(Mutex::new(None));
        let chat = Arc::new(
            LocalChatProvider::new(chat_engine.clone(), setup_workspace.clone())
                .with_telemetry_sink(Arc::new(DesktopTelemetrySink {
                    client: client.clone(),
                }))
                .with_endpoint_resolver(Arc::new(
                    StackspiritEndpointResolver::new()
                        .with_connected_agent_cell(connected_agent.clone()),
                ))
                .with_chat_writer(
                    ChatWriterConfig::new().with_connected_agent_cell(connected_agent.clone()),
                )
                .with_stream_support(StreamSupport::Pinned),
        );

        // The router and Settings share the one `chat.json` store. The router only gates
        // app-owned setup starts; StackSpirit global/project sessions bypass it in core.
        let chat_preferences_store =
            Arc::new(JsonChatPreferences::new(app_data_dir.join("chat.json")));
        let chat_preferences: Arc<dyn ChatPreferencesStore> = chat_preferences_store.clone();
        let chat_preferences_source: Arc<dyn ChatPreferencesSource + Send + Sync> =
            chat_preferences_store;
        let chat_registry = Arc::new(HarnessRegistry::for_home()?);
        let chat_harness = Arc::new(HarnessChatProvider::new(
            chat.clone(),
            chat_preferences_source,
            chat_registry.clone(),
        ));

        let state = Self {
            core,
            hosts,
            known_hosts,
            app_keys_dir,
            runner: Arc::new(SystemCommandRunner),
            client,
            active_host: Mutex::new(None),
            engine,
            engine_keychain: keychain,
            chat,
            connected_agent,
            chat_harness,
            chat_preferences,
            chat_registry,
            chat_engine,
            setup_workspace,
            harness_shutdown: std::sync::atomic::AtomicBool::new(false),
            chat_writers: Mutex::new(HashSet::new()),
            key_verdicts: Mutex::new(HashMap::new()),
            local_agent,
            gate_cache: HostGateCache::new(),
            connection,
        };
        // Best-effort: a missing manifest or empty argv leaves `harness_not_wired`.
        state.install_harness_adapter();
        Ok((state, events))
    }

    /// Registers (or removes) the ACP adapter for the saved default harness.
    ///
    /// Callers that may have live sessions must `remove_adapter().await` first so a switch
    /// cannot orphan a child.
    ///
    /// Synchronous and spawn-free: the adapter only records its launch spec and starts no
    /// child until a Setup `chat_start`. No path, argv or credential is logged.
    pub(crate) fn install_harness_adapter(&self) {
        let spec = self
            .chat_preferences
            .load()
            .ok()
            .and_then(|preferences| preferences.default_harness_id)
            .and_then(|id| self.chat_registry.get(&id).ok().flatten())
            .and_then(|manifest| {
                acp_launch_spec(&manifest, &self.setup_workspace).map(|spec| (manifest, spec))
            });
        match spec {
            Some((manifest, spec)) => {
                let adapter = Arc::new(
                    AcpChatAdapter::new(manifest.id, spec)
                        .with_permission_broker(Arc::new(self.chat_harness.permission_gate())),
                );
                self.chat_harness
                    .set_adapter(adapter, self.setup_workspace.clone());
            }
            None => self.chat_harness.clear_adapter(),
        }
    }

    /// Closes harness adapter children from the synchronous exit hook, bounded and
    /// idempotent like [`Self::request_chat_writer_shutdown`].
    pub fn request_harness_chat_shutdown(&self) {
        if self
            .harness_shutdown
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let chat = self.chat_harness();
        let shutdown = async move { chat.shutdown().await };
        if tokio::runtime::Handle::try_current().is_ok() {
            tauri::async_runtime::spawn(shutdown);
        } else {
            tauri::async_runtime::block_on(shutdown);
        }
    }

    pub(crate) async fn core(&self) -> tokio::sync::MutexGuard<'_, SpiritCore> {
        self.core.lock().await
    }

    /// Feeds the local agent identity into the chat resolver and writers.
    ///
    /// Only the agent reached over the local agent socket is ever recorded, and only as
    /// `local`; a state other than `connected`, or a missing node name, clears it.
    pub(crate) fn sync_connected_agent(&self, view: &spirit_core::LocalAgentView) {
        self.connected_agent.set(connected_agent_from_status(
            &view.state,
            view.node.as_deref(),
        ));
    }

    /// Re-reads the local agent status and refreshes the connected agent. A failed read
    /// clears it: unknown is never co-located.
    pub(crate) async fn refresh_connected_agent(&self) {
        let local = self.local_agent();
        let result = self.core().await.agent_status(local.as_ref()).await;
        match result {
            Ok(view) => self.sync_connected_agent(&view),
            Err(_) => self.connected_agent.set(None),
        }
    }

    /// The live connected-agent slot (tests read it).
    #[cfg(test)]
    pub(crate) fn connected_agent(&self) -> Option<ConnectedAgentNode> {
        self.connected_agent.get()
    }

    /// The one chat service. Command adapters call it; they never own session logic.
    pub(crate) fn chat(&self) -> Arc<LocalChatProvider> {
        self.chat.clone()
    }

    /// The harness router for setup chat commands (start, attach, send, stop, model, log).
    ///
    /// Writer take-over/release and permission replies stay on [`Self::chat`].
    pub(crate) fn chat_harness(&self) -> Arc<HarnessChatProvider> {
        self.chat_harness.clone()
    }

    /// The persisted default-harness store shared with the router.
    pub(crate) fn chat_preferences(&self) -> Arc<dyn ChatPreferencesStore> {
        self.chat_preferences.clone()
    }

    /// The harness registry used to validate and classify a saved default.
    pub(crate) fn chat_registry(&self) -> Arc<HarnessRegistry> {
        self.chat_registry.clone()
    }

    /// Remembers a session whose writer lease this process may hold.
    ///
    /// Only the shell routing key is kept, so the exit hook can release the child. The
    /// lease token, surface id, endpoint and native session id stay in `spirit-core`.
    pub(crate) fn track_chat_writer(&self, session: &ChatSessionId) {
        self.chat_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session.clone());
    }

    /// Forgets a session after an explicit release. Safe when it was never tracked.
    pub(crate) fn forget_chat_writer(&self, session: &ChatSessionId) {
        self.chat_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session);
    }

    /// Takes the tracked sessions so an exit hook releases each one exactly once.
    fn take_chat_writers(&self) -> Vec<ChatSessionId> {
        self.chat_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect()
    }

    /// A snapshot of the sessions whose writer this process may hold.
    fn chat_writer_sessions(&self) -> Vec<ChatSessionId> {
        self.chat_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Re-verifies every held writer now (window focus or resume after sleep).
    ///
    /// The bounded check refreshes a restarted engine's endpoint or flips a replaced
    /// lease read-only. It never attaches and never blocks the UI thread.
    pub(crate) fn request_chat_writer_check(&self) {
        let sessions = self.chat_writer_sessions();
        if sessions.is_empty() {
            return;
        }
        let check = check_writer_sessions(self.chat(), sessions);
        if tokio::runtime::Handle::try_current().is_ok() {
            tauri::async_runtime::spawn(check);
        } else {
            tauri::async_runtime::block_on(check);
        }
    }

    /// Releases every writer child this process may still hold, bounded and panic-free.
    ///
    /// This is the async form of the shutdown hook from `docs/SESSION-TAKEOVER.md` §2.6.
    /// It waits at most three seconds in total; any child still running is left to
    /// [`spirit_core::engine::chat::ChatWriter`]'s non-blocking `Drop` reaper. Release is
    /// not Stop: a running turn may continue on the orchestrator. A second call is a
    /// no-op. No token, surface id, endpoint or path is logged or returned.
    ///
    /// The Tauri exit event is synchronous and uses
    /// [`Self::request_chat_writer_shutdown`] instead.
    #[allow(dead_code)]
    pub async fn shutdown_chat_writers(&self) {
        release_writer_sessions(self.chat(), self.take_chat_writers()).await;
    }

    /// Starts the same bounded shutdown from a synchronous exit callback.
    ///
    /// Outside a runtime thread this waits up to the shared three-second budget; inside one
    /// it spawns the same bounded work and returns. The handle guard avoids entering a
    /// nested runtime; the core manager's `Drop` is the safety net if the process leaves
    /// before the task finishes. Prefer [`Self::shutdown_chat_writers`] where an async hook
    /// is available.
    pub fn request_chat_writer_shutdown(&self) {
        let sessions = self.take_chat_writers();
        if sessions.is_empty() {
            return;
        }
        let chat = self.chat();
        let release = release_writer_sessions(chat, sessions);
        if tokio::runtime::Handle::try_current().is_ok() {
            tauri::async_runtime::spawn(release);
        } else {
            tauri::async_runtime::block_on(release);
        }
    }

    pub(crate) fn hosts(&self) -> Arc<dyn HostStore> {
        self.hosts.clone()
    }

    pub(crate) fn known_hosts(&self) -> &Path {
        &self.known_hosts
    }

    /// App-private directory for the ed25519 key StackSpirit creates for onboarding.
    /// The renderer never receives this path.
    pub(crate) fn app_keys_dir(&self) -> &Path {
        &self.app_keys_dir
    }

    pub(crate) fn runner(&self) -> Arc<dyn CommandRunner> {
        self.runner.clone()
    }

    pub(crate) fn ssh_options(&self, identity_file: Option<PathBuf>) -> SshOptions {
        SshOptions::new(&self.known_hosts).with_identity_file(identity_file)
    }

    pub(crate) async fn connection_manager(&self) -> ConnectionManager {
        self.core.lock().await.connection().clone()
    }

    pub(crate) fn engine_runtime(&self) -> Arc<dyn EngineRuntime> {
        self.engine.runtime.clone()
    }

    /// Refreshes the chat adapter's model list after a provider key changed.
    pub(crate) async fn refresh_chat_models(&self) {
        self.chat_engine.refresh_models().await;
        // Push the new list (and the restarted engine's port) to every mounted chat view.
        self.chat.refresh_setup_models().await;
    }

    /// Warms the bundled engine's model catalog in the background when an orchestrator opens
    /// before any setup/local chat has started the bundled engine, then publishes the
    /// populated catalog to mounted chat views without blocking the initial open.
    pub(crate) fn warm_orchestrator_catalog(&self) {
        if !self.chat_engine.available_models().is_empty() {
            return;
        }
        let engine = self.chat_engine.clone();
        let chat = self.chat.clone();
        tauri::async_runtime::spawn(async move {
            if engine.ensure_ready().await.is_ok() {
                chat.refresh_catalogs().await;
            }
        });
    }

    /// Records the latest verification result for a provider's stored key.
    pub(crate) fn record_key_verdict(&self, status: KeyStatus) {
        self.key_verdicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(status.provider.clone(), status);
    }

    /// Forgets the verification result when a key is replaced or removed.
    pub(crate) fn clear_key_verdict(&self, provider: &str) {
        self.key_verdicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider);
    }

    /// The last verification result for a provider, if the key is still the same one.
    pub(crate) fn key_verdict(&self, provider: &str) -> Option<KeyStatus> {
        self.key_verdicts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider)
            .cloned()
    }

    pub(crate) fn engine_keychain(&self) -> &dyn Keychain {
        self.engine_keychain.as_ref()
    }

    /// Returns the Mac-side local agent client. It never uses SSH.
    pub(crate) fn local_agent(&self) -> Arc<dyn LocalAgentClient> {
        self.local_agent.clone()
    }

    /// Forgets node and path-map evidence that belonged to the previous connection.
    ///
    /// A new host can have a node with the same name; the D6 guard must never
    /// authorize an action from a card or path map read through another connection.
    pub(crate) async fn clear_local_orchestrator_state(&self) {
        let core = self.core().await;
        core.clear_local_node_card();
        core.set_local_agent_paths(&[]);
    }

    pub(crate) fn gate_cache(&self) -> &HostGateCache {
        &self.gate_cache
    }

    pub(crate) fn load_engine_preferences(&self) -> EnginePreferences {
        self.engine.load_preferences()
    }

    pub(crate) fn save_engine_preferences(
        &self,
        preferences: &EnginePreferences,
    ) -> CommandResult<()> {
        self.engine.save_preferences(preferences)
    }

    /// Starts the bundled engine on first run and restores the saved model when the
    /// runtime still reports it. An external choice is never started by this app.
    pub(crate) async fn ensure_engine_setup(&self) -> EngineStatus {
        self.engine.ensure_setup().await
    }

    /// Re-applies the saved model id only when the runtime verifies it.
    pub(crate) async fn apply_saved_model(&self) {
        self.engine.apply_saved_model().await;
    }

    /// Adds the persisted local first-run flag to an engine status reply.
    pub(crate) fn engine_status_with_preferences(&self, status: EngineStatus) -> EngineStatus {
        self.engine.status_with_preferences(status)
    }

    /// Returns the build-time catalog entries the running engine actually reports.
    pub(crate) async fn verified_engine_models(&self, status: &EngineStatus) -> Vec<ModelChoice> {
        self.engine.verified_models(status).await
    }

    pub(crate) fn set_client(&self, client: Option<Arc<dyn StackspiritClient>>) {
        // Every connect, failed connect and disconnect changes the target connection.
        // Cached gate evidence must never survive across that boundary: clear the
        // in-memory cache and publish the build's default snapshot so no view keeps a
        // Ready. The ASIF action flag stays on in the D5 build; the gate is Unknown.
        self.gate_cache.clear();
        self.connection.publish_gates(default_gate_snapshot());
        *self
            .client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = client;
    }

    pub(crate) fn client(&self) -> CommandResult<Arc<dyn StackspiritClient>> {
        self.client
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| {
                SpiritError::new(
                    spirit_core::error::SpiritErrorCode::Conflict,
                    "connect to a host before using fleet commands",
                )
            })
    }

    pub(crate) fn set_active_host(&self, host: Option<HostProfile>) {
        *self
            .active_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = host;
    }

    pub(crate) fn active_host(&self) -> Option<HostProfile> {
        self.active_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Builds a live client for a profile. The SSH runner never touches the network in
    /// tests because host commands are only invoked from the desktop host.
    pub(crate) fn client_for(&self, host: &HostProfile) -> Arc<dyn StackspiritClient> {
        Arc::new(SshStackspiritClient::new(
            self.runner.clone(),
            host.ssh.clone(),
            self.ssh_options(host.identity_file.clone()),
            host.stackspirit_home.clone(),
        ))
    }
}

/// Leaves a set of chat writer sessions (never releasing them) with the shared shutdown budget.
///
/// The loop is inside one timeout so the total cost cannot grow with the number of
/// sessions. A release that is cut short drops its future; `ChatWriter` then reaps the
/// attach child without blocking. Errors are intentionally swallowed: shutdown must not
/// panic or turn a missing writer into a user-visible failure.
/// The connected agent for a local agent status: only a `connected` agent with a node name.
fn connected_agent_from_status(state: &str, node: Option<&str>) -> Option<ConnectedAgentNode> {
    match (state, node) {
        ("connected", Some(node)) if !node.is_empty() => Some(ConnectedAgentNode::local(node)),
        _ => None,
    }
}

async fn release_writer_sessions(chat: Arc<LocalChatProvider>, sessions: Vec<ChatSessionId>) {
    if sessions.is_empty() {
        return;
    }
    let release = async move {
        for session in sessions {
            // Quitting never releases: the lease stays recorded (stale) and the held marker
            // stays for the relaunch to reclaim.
            let _ = chat.leave_writer_on_exit(&session).await;
        }
    };
    let _ = tokio::time::timeout(CHAT_WRITER_SHUTDOWN_BUDGET, release).await;
}

/// Re-verifies a set of held writers with the shared focus/resume budget.
///
/// A lost or replaced lease is published by core as a read-only session view. Errors are
/// intentionally swallowed: focus must never produce a user-visible failure.
async fn check_writer_sessions(chat: Arc<LocalChatProvider>, sessions: Vec<ChatSessionId>) {
    if sessions.is_empty() {
        return;
    }
    let check = async move {
        for session in sessions {
            let _ = chat.probe_writer(&session).await;
        }
    };
    let _ = tokio::time::timeout(CHAT_WRITER_CHECK_BUDGET, check).await;
}

/// The pure launch decision: an ACP orchestrator manifest with a non-empty `chat_argv`
/// yields a spec that starts in `workspace`; anything else yields `None`.
pub(crate) fn acp_launch_spec(
    manifest: &HarnessManifest,
    workspace: &Path,
) -> Option<AcpLaunchSpec> {
    if manifest.surface != HarnessSurface::OrchestratorAndWorkers
        || manifest.protocol != HarnessProtocol::Acp
        || manifest.chat_argv.is_empty()
    {
        return None;
    }
    let mut spec = AcpLaunchSpec::new(manifest.binary.clone()).cwd(workspace);
    spec.args.clone_from(&manifest.chat_argv);
    Some(spec)
}

#[cfg(test)]
mod harness_launch_tests {
    use super::*;
    use spirit_core::harnesses::builtin_harnesses;

    fn manifest(id: &str) -> HarnessManifest {
        builtin_harnesses()
            .into_iter()
            .find(|m| m.id == id)
            .expect("built-in manifest")
    }

    #[test]
    fn acp_builtin_with_chat_argv_yields_a_spec() {
        let m = manifest("goose");
        let spec = acp_launch_spec(&m, Path::new("/tmp/ws")).expect("spec");
        assert_eq!(spec.program, m.binary);
        assert_eq!(spec.args, m.chat_argv);
        assert_eq!(spec.cwd.as_deref(), Some(Path::new("/tmp/ws")));
    }

    #[test]
    fn non_acp_or_empty_argv_yields_none() {
        assert!(acp_launch_spec(&manifest("opencode"), Path::new("/tmp/ws")).is_none());
        let mut m = manifest("goose");
        m.chat_argv.clear();
        assert!(acp_launch_spec(&m, Path::new("/tmp/ws")).is_none());
    }
}

#[cfg(test)]
mod connected_agent_tests {
    use super::*;
    use spirit_core::LocalAgentView;

    fn view(state: &str, node: Option<&str>) -> LocalAgentView {
        LocalAgentView {
            state: state.to_owned(),
            node: node.map(str::to_owned),
            protocol: None,
            last_heartbeat: None,
            last_error: None,
            cache_entries: 0,
            cache_bytes: 0,
            cache_oldest_at: None,
            surfaces: Vec::new(),
        }
    }

    #[test]
    fn a_connected_agent_with_a_node_feeds_the_chat_provider_and_disconnect_clears_it() {
        let dir =
            std::env::temp_dir().join(format!("ss246-connected-agent-{}", std::process::id()));
        let (state, _events) = AppState::new(dir.clone()).expect("state");
        assert_eq!(state.connected_agent(), None);

        state.sync_connected_agent(&view("connected", Some("macbook")));
        assert_eq!(
            state.connected_agent(),
            Some(ConnectedAgentNode::local("macbook"))
        );

        // Re-pairing can report another node; the slot follows it.
        state.sync_connected_agent(&view("connected", Some("studio")));
        assert_eq!(
            state.connected_agent(),
            Some(ConnectedAgentNode::local("studio"))
        );

        for status in ["disconnected", "reconnecting", "not_enrolled"] {
            state.sync_connected_agent(&view("connected", Some("macbook")));
            state.sync_connected_agent(&view(status, Some("macbook")));
            assert_eq!(state.connected_agent(), None, "{status} must clear it");
        }
        state.sync_connected_agent(&view("connected", None));
        assert_eq!(state.connected_agent(), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
