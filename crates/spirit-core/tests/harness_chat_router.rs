//! Phase 1b harness chat router tests.
//!
//! Every test uses a fake `ChatTransport` delegate that only records calls. No test
//! spawns a child, opens a socket, starts an engine or writes a harness manifest; the
//! registry only reads built-ins or a temporary `chat.json`.

use std::fs;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use spirit_core::engine::chat::{
    CHAT_PREFERENCES_VERSION, ChatAccess, ChatLogPage, ChatLogQuery, ChatMessage, ChatPreferences,
    ChatPreferencesSource, ChatPreferencesStore, ChatSendReceipt, ChatSessionId,
    ChatSessionLocation, ChatSessionState, ChatSessionView, ChatStartInput, ChatTransport,
    HarnessChatGate, HarnessChatProvider, JsonChatPreferences,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::harnesses::{HarnessProtocol, HarnessRegistry, builtin_harnesses};
use spirit_core::time::Timestamp;

fn local_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Local,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

fn global_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Global,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

fn project_input(project: &str) -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Project(project.to_owned()),
        project: Some(project.to_owned()),
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

fn preferences(id: Option<&str>) -> ChatPreferences {
    ChatPreferences {
        version: CHAT_PREFERENCES_VERSION,
        default_harness_id: id.map(str::to_owned),
    }
}

fn ready_gate() -> HarnessChatGate {
    HarnessChatGate::Ready {
        harness_id: "opencode".to_owned(),
        protocol: HarnessProtocol::OpencodeHttp,
    }
}

fn ready_view(session: &ChatSessionId) -> ChatSessionView {
    ChatSessionView {
        session: session.clone(),
        location: ChatSessionLocation::Local,
        state: ChatSessionState::Ready,
        attached: true,
        streaming_supported: true,
        model: None,
        available_models: None,
        usage: None,
        started_at: None,
        last_event_at: None,
        error: None,
        pending_permissions: None,
        retry: None,
        ownership: None,
        access: ChatAccess::Owner,
        writer: None,
        harness: None,
    }
}

struct FakeTransport {
    calls: Mutex<Vec<String>>,
    start_error: Option<SpiritError>,
}

impl FakeTransport {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            start_error: None,
        }
    }

    fn failing_start(error: SpiritError) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            start_error: Some(error),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record(&self, call: String) {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(call);
    }
}

fn assert_calls(delegate: &FakeTransport, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|call| (*call).to_owned()).collect();
    assert_eq!(delegate.calls(), expected);
}

#[async_trait]
impl ChatTransport for FakeTransport {
    async fn start(&self, input: ChatStartInput) -> Result<ChatSessionView, SpiritError> {
        let session = input.session.as_wire();
        self.record(format!("start:{session}"));
        if let Some(error) = &self.start_error {
            return Err(error.clone());
        }
        Ok(ready_view(&input.session))
    }

    async fn attach(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        let name = session.as_wire();
        self.record(format!("attach:{name}"));
        Ok(ready_view(session))
    }

    async fn send(
        &self,
        session: &ChatSessionId,
        text: &str,
    ) -> Result<ChatSendReceipt, SpiritError> {
        let name = session.as_wire();
        self.record(format!("send:{name}"));
        Ok(ChatSendReceipt {
            session: session.clone(),
            message: ChatMessage::user("msg_test", text, Timestamp::epoch()),
            accepted: true,
        })
    }

    async fn send_turn(
        &self,
        session: &ChatSessionId,
        text: &str,
        _variant: Option<&str>,
        _attachments: &[spirit_core::engine::chat::ChatAttachment],
    ) -> Result<ChatSendReceipt, SpiritError> {
        let name = session.as_wire();
        self.record(format!("send_turn:{name}"));
        Ok(ChatSendReceipt {
            session: session.clone(),
            message: ChatMessage::user("msg_test", text, Timestamp::epoch()),
            accepted: true,
        })
    }

    async fn stop(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        let name = session.as_wire();
        self.record(format!("stop:{name}"));
        Ok(ready_view(session))
    }

    async fn compact(&self, session: &ChatSessionId) -> Result<ChatSessionView, SpiritError> {
        let name = session.as_wire();
        self.record(format!("compact:{name}"));
        Ok(ready_view(session))
    }

    async fn provision_orchestrator(&self, project: &str) -> Result<ChatSessionView, SpiritError> {
        self.record(format!("provision_orchestrator:{project}"));
        Ok(ready_view(&ChatSessionId::Project(project.to_owned())))
    }

    async fn set_model(
        &self,
        session: &ChatSessionId,
        model_id: &str,
    ) -> Result<ChatSessionView, SpiritError> {
        let name = session.as_wire();
        self.record(format!("set_model:{name}:{model_id}"));
        Ok(ready_view(session))
    }

    async fn log(
        &self,
        session: &ChatSessionId,
        _query: &ChatLogQuery,
    ) -> Result<ChatLogPage, SpiritError> {
        let name = session.as_wire();
        self.record(format!("log:{name}"));
        Ok(ChatLogPage {
            messages: Vec::new(),
            next: None,
            truncated: false,
        })
    }
}

#[tokio::test]
async fn fresh_and_missing_preferences_start_setup_once_on_opencode() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));

    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(ChatPreferences::default()),
        registry.clone(),
    );
    let view = provider.start(local_input()).await.unwrap();
    assert_eq!(view.session, ChatSessionId::Local);
    assert_calls(&delegate, &["start:local"]);
    let capture = provider
        .capture(&ChatSessionId::Local)
        .expect("a ready start captures the harness");
    assert_eq!(capture.harness_id(), "opencode");
    assert_eq!(capture.protocol(), HarnessProtocol::OpencodeHttp);
    assert_eq!(provider.gate(), ready_gate());

    // A JsonChatPreferences with no file is the documented legacy OpenCode default.
    let missing_store = JsonChatPreferences::new(directory.path().join("chat.json"));
    assert!(!missing_store.path().exists());
    let missing_delegate = Arc::new(FakeTransport::new());
    let missing =
        HarnessChatProvider::new(missing_delegate.clone(), Arc::new(missing_store), registry);
    missing.start(local_input()).await.unwrap();
    assert_calls(&missing_delegate, &["start:local"]);
    assert_eq!(
        missing
            .capture(&ChatSessionId::Local)
            .expect("a ready start captures the harness")
            .harness_id(),
        "opencode"
    );
}

#[tokio::test]
async fn acp_default_gates_before_the_delegate_and_stores_no_capture() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(preferences(Some("goose"))),
        registry,
    );

    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "harness_not_wired");
    assert_calls(&delegate, &[]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());
    assert_eq!(
        provider.gate(),
        HarnessChatGate::HarnessNotWired {
            harness_id: "goose".to_owned(),
            protocol: HarnessProtocol::Acp,
        }
    );
}

#[tokio::test]
async fn gate_reasons_are_stable_for_workers_unknown_and_unreadable_settings() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let settings = JsonChatPreferences::new(directory.path().join("chat.json"));

    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(preferences(Some("claude-code"))),
        registry.clone(),
    );
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "harness_worker_only");
    assert_calls(&delegate, &[]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());

    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(preferences(Some("not-registered"))),
        registry.clone(),
    );
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "harness_missing");
    assert_calls(&delegate, &[]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());

    let corrupt = br#"{not valid json"#;
    fs::write(settings.path(), corrupt).unwrap();
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(settings.clone()),
        registry.clone(),
    );
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "chat_settings_unreadable");
    assert_calls(&delegate, &[]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());
    assert_eq!(fs::read(settings.path()).unwrap(), corrupt);

    let future = br#"{"version":99,"default_harness_id":"opencode"}"#;
    fs::write(settings.path(), future).unwrap();
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(delegate.clone(), Arc::new(settings), registry);
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "chat_settings_unreadable");
    assert_calls(&delegate, &[]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());
    assert_eq!(
        fs::read(directory.path().join("chat.json")).unwrap(),
        future
    );
}

#[tokio::test]
async fn changing_the_default_does_not_rebind_a_captured_setup_session() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let settings = Arc::new(JsonChatPreferences::new(directory.path().join("chat.json")));
    settings.save(&preferences(Some("opencode"))).unwrap();

    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(delegate.clone(), settings.clone(), registry);
    provider.start(local_input()).await.unwrap();
    let captured = provider
        .capture(&ChatSessionId::Local)
        .expect("a ready start captures the harness");
    assert_eq!(captured.harness_id(), "opencode");
    assert_eq!(captured.protocol(), HarnessProtocol::OpencodeHttp);

    settings.save(&preferences(Some("goose"))).unwrap();
    assert_eq!(
        provider.gate(),
        HarnessChatGate::HarnessNotWired {
            harness_id: "goose".to_owned(),
            protocol: HarnessProtocol::Acp,
        }
    );

    provider.attach(&ChatSessionId::Local).await.unwrap();
    assert_calls(&delegate, &["start:local", "attach:local"]);
    assert_eq!(
        provider.capture(&ChatSessionId::Local).unwrap(),
        captured,
        "a default change must not rebind an existing setup session"
    );
}

#[tokio::test]
async fn a_legacy_setup_attach_is_treated_as_opencode() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(preferences(Some("goose"))),
        registry,
    );

    provider.attach(&ChatSessionId::Local).await.unwrap();
    assert_calls(&delegate, &["attach:local"]);
    let capture = provider
        .capture(&ChatSessionId::Local)
        .expect("a legacy setup session is OpenCode");
    assert_eq!(capture.harness_id(), "opencode");
    assert_eq!(capture.protocol(), HarnessProtocol::OpencodeHttp);
}

struct PanickingPreferences;

impl ChatPreferencesSource for PanickingPreferences {
    fn resolve(&self) -> Result<ChatPreferences, spirit_core::engine::chat::ChatSettingsError> {
        panic!("STACKSPIRIT sessions must not consult the harness default");
    }
}

#[tokio::test]
async fn stackspirit_sessions_and_provisioning_bypass_the_harness_default() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::new());
    let provider =
        HarnessChatProvider::new(delegate.clone(), Arc::new(PanickingPreferences), registry);

    let global = provider.start(global_input()).await.unwrap();
    let project = provider.start(project_input("demo")).await.unwrap();
    let provisioned = provider.provision_orchestrator("demo").await.unwrap();

    assert_eq!(global.session, ChatSessionId::Global);
    assert_eq!(project.session, ChatSessionId::Project("demo".to_owned()));
    assert_eq!(
        provisioned.session,
        ChatSessionId::Project("demo".to_owned())
    );
    assert_calls(
        &delegate,
        &[
            "start:global",
            "start:project:demo",
            "provision_orchestrator:demo",
        ],
    );
    assert!(provider.capture(&ChatSessionId::Global).is_none());
    assert!(
        provider
            .capture(&ChatSessionId::Project("demo".to_owned()))
            .is_none()
    );
}

#[tokio::test]
async fn delegate_errors_pass_through_unchanged_and_do_not_capture() {
    let expected = SpiritError::new(SpiritErrorCode::Engine, "engine: the bundled engine exited")
        .with_hint("Restart the setup assistant.");
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::failing_start(expected.clone()));
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(ChatPreferences::default()),
        registry,
    );

    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error, expected);
    assert_calls(&delegate, &["start:local"]);
    assert!(provider.capture(&ChatSessionId::Local).is_none());
}

#[tokio::test]
async fn gate_errors_do_not_leak_the_registry_path_or_prose() {
    let directory = tempfile::tempdir().unwrap();
    let registry = HarnessRegistry::new(directory.path().join("harnesses"));
    let mut manifest = builtin_harnesses()
        .into_iter()
        .find(|manifest| manifest.id == "goose")
        .expect("the goose builtin exists");
    manifest.id = "fixture-acp".to_owned();
    manifest.name = "Fixture ACP".to_owned();
    manifest.tos_note = "fixture-secret-prose-marker".to_owned();
    manifest.builtin = false;
    registry.save_custom(manifest).unwrap();

    let provider = HarnessChatProvider::new(
        Arc::new(FakeTransport::new()),
        Arc::new(preferences(Some("fixture-acp"))),
        Arc::new(registry),
    );
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert_eq!(error.message, "harness_not_wired");

    let rendered = format!("{error:?}");
    assert!(!rendered.contains(directory.path().to_string_lossy().as_ref()));
    assert!(!rendered.contains("fixture-secret-prose-marker"));
    assert!(!rendered.contains("http"));
    assert!(!rendered.contains("://"));
    assert!(!rendered.contains("sk-"));
}

#[tokio::test]
async fn turn_and_read_methods_delegate_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(ChatPreferences::default()),
        registry,
    );

    let receipt = provider.send(&ChatSessionId::Local, "hello").await.unwrap();
    assert_eq!(receipt.session, ChatSessionId::Local);
    provider
        .send_turn(&ChatSessionId::Local, "hello", Some("high"), &[])
        .await
        .unwrap();
    provider.stop(&ChatSessionId::Local).await.unwrap();
    provider
        .set_model(&ChatSessionId::Local, "opencode/model")
        .await
        .unwrap();
    provider
        .log(&ChatSessionId::Local, &ChatLogQuery::default())
        .await
        .unwrap();

    assert_calls(
        &delegate,
        &[
            "send:local",
            "send_turn:local",
            "stop:local",
            "set_model:local:opencode/model",
            "log:local",
        ],
    );
}

#[test]
fn local_session_wire_round_trips_and_rejects_bad_combinations() {
    let parsed = ChatSessionId::parse("local").unwrap();
    assert_eq!(parsed, ChatSessionId::Local);
    assert_eq!(parsed.as_wire(), "local");
    assert_eq!(serde_json::to_string(&parsed).unwrap(), "\"local\"");
    assert_eq!(
        serde_json::from_str::<ChatSessionId>("\"local\"").unwrap(),
        ChatSessionId::Local
    );
    assert!(parsed.project_name().is_none());
    assert!(ChatSessionId::parse("local:x").is_err());
    assert!(ChatSessionId::parse("Local").is_err());
}

#[tokio::test]
async fn setup_never_consults_the_default_and_local_resolves_it() {
    let directory = tempfile::tempdir().unwrap();
    let registry = Arc::new(HarnessRegistry::new(directory.path().join("harnesses")));
    let delegate = Arc::new(FakeTransport::new());
    let provider = HarnessChatProvider::new(
        delegate.clone(),
        Arc::new(preferences(Some("goose"))),
        registry,
    );
    let view = provider
        .start(ChatStartInput {
            session: ChatSessionId::Setup,
            project: None,
            location: ChatSessionLocation::Local,
            resume: None,
        })
        .await
        .unwrap();
    assert_eq!(view.session, ChatSessionId::Setup);
    assert_calls(&delegate, &["start:setup"]);
    assert!(provider.capture(&ChatSessionId::Setup).is_none());
    // Local with the same ACP default (no adapter) is gated and creates nothing.
    let error = provider.start(local_input()).await.unwrap_err();
    assert_eq!(error.message, "harness_not_wired");
    assert_calls(&delegate, &["start:setup"]);
}

// ---- ACP permission round-trip (ss-203) ------------------------------------------------

mod permission {
    use super::*;
    use std::time::Duration;

    use spirit_core::engine::chat::{
        ChatEvent, ChatPermissionDecision, ChatPermissionPrompt, HarnessAbort, HarnessAccepted,
        HarnessChatAdapter, HarnessEvent, HarnessNativeId, HarnessPermissionBroker,
        HarnessPermissionDecision, HarnessPermissionOutcome, HarnessPermissionRequest,
        HarnessSession, HarnessStart, HarnessTurn,
    };
    use tokio::sync::mpsc;

    const NATIVE: &str = "native-203-secret";
    const RAW: &str = "raw-tool-input-203";

    /// Emits a permission event, then waits on the shared gate like the ACP adapter does.
    struct PermAdapter {
        gate: spirit_core::engine::chat::HarnessPermissionGate,
        /// Also issue a second concurrent request, as a harness could.
        second: bool,
        results: Arc<Mutex<Vec<HarnessPermissionDecision>>>,
    }

    #[async_trait]
    impl HarnessChatAdapter for PermAdapter {
        fn harness_id(&self) -> &str {
            "goose"
        }
        fn protocol(&self) -> HarnessProtocol {
            HarnessProtocol::Acp
        }
        async fn preflight(&self) -> Result<HarnessChatGate, SpiritError> {
            Ok(HarnessChatGate::Ready {
                harness_id: "goose".to_owned(),
                protocol: HarnessProtocol::Acp,
            })
        }
        async fn start(&self, _input: HarnessStart) -> Result<HarnessSession, SpiritError> {
            Ok(HarnessSession::new(
                "goose",
                HarnessProtocol::Acp,
                Some(HarnessNativeId::new(NATIVE)),
            ))
        }
        async fn send_turn(
            &self,
            _session: &HarnessSession,
            _turn: HarnessTurn,
            events: mpsc::Sender<HarnessEvent>,
        ) -> Result<HarnessAccepted, SpiritError> {
            let gate = self.gate.clone();
            let second = self.second;
            let results = Arc::clone(&self.results);
            tokio::spawn(async move {
                let id = "msg_a".to_owned();
                let _ = events
                    .send(HarnessEvent::MessageStart {
                        message_id: id.clone(),
                    })
                    .await;
                let prompt = ChatPermissionPrompt {
                    id: "perm_TESTPROMPT".to_owned(),
                    permission: "shell".to_owned(),
                    patterns: vec!["cargo test".to_owned()],
                    created_at: Timestamp::epoch(),
                };
                let request = HarnessPermissionRequest {
                    permission: "shell".to_owned(),
                    patterns: vec!["cargo test".to_owned()],
                };
                let _ = events
                    .send(HarnessEvent::Permission {
                        prompt: prompt.clone(),
                    })
                    .await;
                let extra = second.then(|| {
                    let gate = gate.clone();
                    let request = request.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let other = ChatPermissionPrompt {
                            id: "perm_SECOND".to_owned(),
                            ..ChatPermissionPrompt {
                                id: String::new(),
                                permission: "shell".to_owned(),
                                patterns: Vec::new(),
                                created_at: Timestamp::epoch(),
                            }
                        };
                        gate.decide(&other, &request).await
                    })
                });
                let decision = gate.decide(&prompt, &request).await;
                if let Some(extra) = extra {
                    assert_eq!(extra.await.unwrap(), HarnessPermissionDecision::Cancel);
                }
                results.lock().unwrap().push(decision);
                match decision {
                    HarnessPermissionDecision::AllowOnce
                    | HarnessPermissionDecision::AllowAlways => {
                        let _ = events
                            .send(HarnessEvent::TextDelta {
                                message_id: id.clone(),
                                part_id: None,
                                text: "ran".to_owned(),
                            })
                            .await;
                        let _ = events
                            .send(HarnessEvent::Done {
                                message_id: id,
                                truncated: false,
                            })
                            .await;
                    }
                    _ => {
                        let _ = events
                            .send(HarnessEvent::Error {
                                error: SpiritError::new(
                                    SpiritErrorCode::Conflict,
                                    "harness_permission_cancelled: the request was not allowed",
                                ),
                            })
                            .await;
                    }
                }
            });
            Ok(HarnessAccepted {
                message_id: "msg_a".to_owned(),
            })
        }
        async fn abort(&self, _session: &HarnessSession) -> Result<HarnessAbort, SpiritError> {
            Ok(HarnessAbort::stopped())
        }
        async fn close(&self, _session: &HarnessSession) -> Result<(), SpiritError> {
            Ok(())
        }
    }

    struct Rig {
        provider: Arc<HarnessChatProvider>,
        results: Arc<Mutex<Vec<HarnessPermissionDecision>>>,
        _dir: tempfile::TempDir,
    }

    async fn rig(timeout: Option<Duration>, second: bool) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(HarnessRegistry::new(dir.path().join("harnesses")));
        let delegate = Arc::new(FakeTransport::new());
        let mut provider =
            HarnessChatProvider::new(delegate, Arc::new(preferences(Some("goose"))), registry);
        if let Some(timeout) = timeout {
            provider = provider.with_permission_timeout(timeout);
        }
        let results = Arc::new(Mutex::new(Vec::new()));
        let adapter = Arc::new(PermAdapter {
            gate: provider.permission_gate(),
            second,
            results: Arc::clone(&results),
        });
        provider.set_adapter(adapter, "/tmp/ss-203-private-workspace");
        let provider = Arc::new(provider);
        provider.start(local_input()).await.unwrap();
        Rig {
            provider,
            results,
            _dir: dir,
        }
    }

    async fn wait_for<F: Fn(&ChatSessionView) -> bool>(rig: &Rig, f: F) -> ChatSessionView {
        for _ in 0..300 {
            let view = rig.provider.attach(&ChatSessionId::Local).await.unwrap();
            if f(&view) {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not reached");
    }

    fn pending_id(view: &ChatSessionView) -> Option<String> {
        view.pending_permissions
            .as_ref()
            .and_then(|p| p.first())
            .map(|p| p.id.clone())
    }

    async fn pending(rig: &Rig) -> (String, ChatSessionView) {
        rig.provider
            .send(&ChatSessionId::Local, "go")
            .await
            .unwrap();
        let view = wait_for(rig, |v| v.pending_permissions.is_some()).await;
        // The adapter publishes the prompt before it registers with the gate; wait for
        // the registration so a response cannot race it and be dropped as unknown.
        let gate = rig.provider.permission_gate();
        for _ in 0..300 {
            if gate.has_pending() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (pending_id(&view).unwrap(), view)
    }

    #[tokio::test]
    async fn pending_prompt_shows_and_allow_once_reaches_done() {
        let rig = rig(None, false).await;
        let mut events = rig.provider.subscribe();
        let (id, view) = pending(&rig).await;
        assert_eq!(view.state, ChatSessionState::Streaming);
        assert_eq!(view.pending_permissions.as_ref().unwrap().len(), 1);
        // Nothing auto-answers while the owner has not decided.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(rig.results.lock().unwrap().is_empty());
        assert!(rig.provider.permission_gate().is_pending(&id));

        let (outcome, after) = rig
            .provider
            .respond_permission_outcome(&ChatSessionId::Local, &id, ChatPermissionDecision::Once)
            .await
            .unwrap();
        assert_eq!(outcome, HarnessPermissionOutcome::Resolved);
        assert!(after.pending_permissions.is_none());
        let done = wait_for(&rig, |v| v.state == ChatSessionState::Ready).await;
        assert!(done.pending_permissions.is_none());
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::AllowOnce]
        );
        // A session event carried the prompt and nothing leaked.
        let mut saw_prompt = false;
        while let Ok(event) = events.try_recv() {
            let text = format!("{event:?}");
            for needle in [NATIVE, RAW, "ss-203-private"] {
                assert!(!text.contains(needle), "{needle} leaked");
            }
            if let ChatEvent::Session { session, .. } = &event {
                saw_prompt |= session.pending_permissions.is_some();
            }
        }
        assert!(saw_prompt);
    }

    #[tokio::test]
    async fn reject_resolves_and_the_turn_errors_honestly() {
        let rig = rig(None, false).await;
        let (id, _) = pending(&rig).await;
        rig.provider
            .respond_permission(&ChatSessionId::Local, &id, ChatPermissionDecision::Reject)
            .await
            .unwrap();
        let view = wait_for(&rig, |v| v.state == ChatSessionState::Error).await;
        assert!(view.pending_permissions.is_none());
        assert!(
            view.error
                .unwrap()
                .message
                .starts_with("harness_permission_cancelled")
        );
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::RejectOnce]
        );
    }

    #[tokio::test]
    async fn timeout_cancels_and_clears_the_prompt() {
        let rig = rig(Some(Duration::from_millis(150)), false).await;
        let _ = pending(&rig).await;
        let view = wait_for(&rig, |v| v.pending_permissions.is_none()).await;
        assert!(view.pending_permissions.is_none());
        wait_for(&rig, |v| v.state == ChatSessionState::Error).await;
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::Cancel]
        );
        assert!(!rig.provider.permission_gate().has_pending());
    }

    #[tokio::test]
    async fn unknown_or_duplicate_ids_are_a_typed_no_op() {
        let rig = rig(None, false).await;
        let (id, before) = pending(&rig).await;
        for wrong in ["perm_OTHER", "", "per_opencode"] {
            let (outcome, view) = rig
                .provider
                .respond_permission_outcome(
                    &ChatSessionId::Local,
                    wrong,
                    ChatPermissionDecision::Once,
                )
                .await
                .unwrap();
            assert_eq!(outcome, HarnessPermissionOutcome::NotPending);
            assert_eq!(pending_id(&view), Some(id.clone()));
            assert_eq!(view.state, before.state);
        }
        assert!(rig.results.lock().unwrap().is_empty());
        // First valid answer wins; the duplicate is a no-op.
        rig.provider
            .respond_permission(&ChatSessionId::Local, &id, ChatPermissionDecision::Once)
            .await
            .unwrap();
        let (outcome, _) = rig
            .provider
            .respond_permission_outcome(&ChatSessionId::Local, &id, ChatPermissionDecision::Reject)
            .await
            .unwrap();
        assert_eq!(outcome, HarnessPermissionOutcome::NotPending);
        wait_for(&rig, |v| v.state == ChatSessionState::Ready).await;
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::AllowOnce]
        );
        // Other sessions never reach the harness gate.
        assert!(!rig.provider.owns_permission(&ChatSessionId::Global));
        let error = rig
            .provider
            .respond_permission(&ChatSessionId::Global, &id, ChatPermissionDecision::Once)
            .await
            .unwrap_err();
        assert!(error.message.starts_with("permission_not_pending"));
    }

    #[tokio::test]
    async fn a_second_request_while_pending_is_cancelled_and_the_first_is_unaffected() {
        let rig = rig(None, true).await;
        let (id, _) = pending(&rig).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        // The second request was cancelled at once; the first is still the shown prompt.
        let view = rig.provider.attach(&ChatSessionId::Local).await.unwrap();
        assert_eq!(pending_id(&view), Some(id.clone()));
        rig.provider
            .respond_permission(&ChatSessionId::Local, &id, ChatPermissionDecision::Once)
            .await
            .unwrap();
        wait_for(&rig, |v| v.state == ChatSessionState::Ready).await;
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::AllowOnce]
        );
    }

    #[tokio::test]
    async fn stop_clears_the_prompt_and_cancels() {
        let rig = rig(None, false).await;
        let _ = pending(&rig).await;
        let view = rig.provider.stop(&ChatSessionId::Local).await.unwrap();
        assert!(view.pending_permissions.is_none());
        assert_eq!(view.state, ChatSessionState::Stopped);
        for _ in 0..100 {
            if !rig.results.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::Cancel]
        );
        assert!(!rig.provider.permission_gate().has_pending());
    }

    #[tokio::test]
    async fn shutdown_clears_the_prompt_and_cancels() {
        let rig = rig(None, false).await;
        let (id, _) = pending(&rig).await;
        rig.provider.shutdown().await;
        assert!(!rig.provider.permission_gate().is_pending(&id));
        for _ in 0..100 {
            if !rig.results.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *rig.results.lock().unwrap(),
            vec![HarnessPermissionDecision::Cancel]
        );
        // The session is gone: a late reply is a typed no-op error.
        let error = rig
            .provider
            .respond_permission(&ChatSessionId::Local, &id, ChatPermissionDecision::Once)
            .await
            .unwrap_err();
        assert!(error.message.starts_with("permission_not_pending"));
    }
}
