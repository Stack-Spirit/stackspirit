//! Desktop -> Home Universal Session proof.
//!
//! One authenticated node (`macbook`) has two surfaces on the same session: the
//! StackSpirit Desktop surface that holds the live lease (`holder: "stackspirit"`,
//! `SurfaceKind::Desktop`, `app: "stackspirit-desktop"`) and the co-located paired
//! bridge surface that mirrors the Desktop app's turns. The bridge sends a user turn
//! and an assistant reply through the Home gateway's `SurfaceEvent` path, exercising
//! `verify_surface_writer`'s co-located Desktop allowance and the persisted session log.
//!
//! The tail is read and serialised exactly as `stackspirit --json session tail` does:
//! `SessionLog::open_read(..).read_all()` then one `serde_json::to_string(&EventEnvelope)`
//! line per event. A takeover by an Antigravity surface on the same node fences the
//! bridge (`LeaseRevoked`); Desktop re-taking the lease lets the bridge mirror again.
//!
//! Hermetic: a temporary home, a fake clock and no harness process, network or real
//! `~/.stackspirit`.

mod support;

use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use stackspirit_core::agent::gateway::{self, GatewayOptions, GatewayOutcome};
use stackspirit_core::agent::{
    EnrollRequest, auth, create_pending, create_pending_surface, issue_surface_token, redeem,
};
use stackspirit_core::{AdapterRegistry, CoreError, Deps};
use stackspirit_protocol::agent::surface::{SurfaceEvent, SurfaceTurn, SurfaceTurnState};
use stackspirit_protocol::{
    AgentCapabilities, AgentFrame, AssistantMessage, Clock, EventBody, FakeClock, Lease, MemoryLog, NodeName,
    SecretName, Session, SessionId, SessionRole, SessionState, Surface, SurfaceId, SurfaceKind, Timestamp, UserMessage,
    new_lease_token,
};
use stackspirit_store::session_log::SessionLog;
use stackspirit_store::{NodePaths, Store};
use support::fake_git::FakeGit;
use tempfile::TempDir;

const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const DESKTOP_HOLDER: &str = "stackspirit";
const DESKTOP_APP: &str = "stackspirit-desktop";

fn ts() -> Timestamp {
    Timestamp::parse("2026-12-04T10:00:00Z").expect("timestamp")
}

fn node_name(name: &str) -> NodeName {
    NodeName::parse(name).expect("node slug")
}

fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[7_u8; 32])
}

fn public_hex(key: &SigningKey) -> String {
    key.verifying_key()
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn signature_hex(key: &SigningKey, nonce: &str, home: &str, connection: &str) -> String {
    key.sign(&auth::handshake_payload(nonce, home, connection))
        .to_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn capabilities() -> AgentCapabilities {
    let mut harnesses = std::collections::BTreeMap::new();
    harnesses.insert("opencode".to_owned(), "1.0.0".to_owned());
    AgentCapabilities {
        os: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        agent_version: "0.3.0".to_owned(),
        harnesses,
        git_version: Some("git version 2.47.0".to_owned()),
        labels: vec!["test".to_owned()],
        secret_names: vec![SecretName::parse("BUILD_TOKEN").expect("secret name")],
        projects: Vec::new(),
    }
}

fn test_deps(root: &Path, clock: Arc<FakeClock>, log: Arc<MemoryLog>) -> Deps {
    let paths = NodePaths::new(root);
    paths.ensure().expect("node paths");
    Deps {
        paths,
        config: Arc::new(stackspirit_protocol::StackspiritConfig::with_defaults_for_tests()),
        node: node_name("home-1"),
        clock,
        log,
        adapters: Arc::new(AdapterRegistry::new()),
        windows: Arc::new(stackspirit_tmux::fake::FakeWindows::new()),
        git: Arc::new(FakeGit::new().with_head_sha("0123456789abcdef0123456789abcdef01234567")),
        cmd: Arc::new(stackspirit_core::SystemRunner),
        rng: Arc::new(stackspirit_core::FixedRng(0)),
    }
}

fn test_store(root: &Path, clock: &Arc<FakeClock>) -> Store {
    Store::open(&NodePaths::new(root))
        .expect("store opens")
        .with_clock(clock.clone())
}

fn activate(root: &Path, clock: &Arc<FakeClock>, name: &NodeName, key: &SigningKey) {
    let store = test_store(root, clock);
    let pending = create_pending(&store, name, &["darwin-arm64".to_owned()], clock.now()).expect("pending node");
    let request = EnrollRequest {
        code: pending.code,
        public_key: public_hex(key),
        agent_version: "0.3.0".to_owned(),
        capabilities: capabilities(),
        paths: Vec::new(),
    };
    redeem(&store, &request, clock.now()).expect("redeem code");
}

/// Creates a universal session owned by `node` and its empty canonical log.
fn seed_session(root: &Path, store: &Store, node: &NodeName, id: &str, clock: &Arc<FakeClock>) -> SessionId {
    let id = SessionId::parse(id).expect("session id");
    let now = clock.now();
    store
        .upsert_session(&Session {
            id: id.clone(),
            project: None,
            job_id: None,
            role: Some(SessionRole::User),
            title: "desktop turn proof".to_owned(),
            parent_session_id: None,
            node: node.clone(),
            cwd: "/tmp/desktop-turn-proof".to_owned(),
            state: SessionState::Idle,
            executor: None,
            last_seq: 0,
            last_capsule_id: None,
            log_bytes: 0,
            created_at: now,
            updated_at: now,
        })
        .expect("session row");
    let log = SessionLog::create(&NodePaths::new(root), &id, clock.clone()).expect("session log");
    log.sync().expect("sync empty log");
    id
}

/// Registers a surface bound to `session` and makes it the live owner of the lease.
fn own_session(store: &Store, session: &SessionId, surface: &Surface, now: Timestamp) {
    store.upsert_surface(surface).expect("surface row");
    store
        .take_lease(&Lease {
            session_id: session.clone(),
            surface_id: Some(surface.id.clone()),
            surface_kind: surface.kind,
            node: surface.node.clone(),
            holder: surface.holder.clone(),
            token: new_lease_token(),
            acquired_at: now,
            heartbeat_at: now,
        })
        .expect("take lease");
}

fn desktop_surface(node: &NodeName, session: &SessionId, now: Timestamp) -> Surface {
    Surface {
        id: SurfaceId::new(),
        kind: SurfaceKind::Desktop,
        node: node.clone(),
        holder: DESKTOP_HOLDER.to_owned(),
        app: Some(DESKTOP_APP.to_owned()),
        cwd: None,
        metadata: serde_json::json!({"session": session.as_str()}),
        created_at: now,
        last_seen_at: now,
    }
}

fn antigravity_surface(node: &NodeName, session: &SessionId, now: Timestamp) -> Surface {
    Surface {
        id: SurfaceId::new(),
        kind: SurfaceKind::Antigravity,
        node: node.clone(),
        holder: "antigravity".to_owned(),
        app: Some("antigravity".to_owned()),
        cwd: None,
        metadata: serde_json::json!({"session": session.as_str()}),
        created_at: now,
        last_seen_at: now,
    }
}

/// Pairs the co-located bridge surface and returns its id and one-time token.
fn pair_bridge_surface(store: &Store, node: &NodeName, session: &SessionId, now: Timestamp) -> (SurfaceId, String) {
    let pending =
        create_pending_surface(store, node, session, SurfaceKind::Opencode, Some("opencode"), now).expect("pending");
    let issued = issue_surface_token(
        store,
        node,
        &pending.surface.id,
        session,
        "opencode",
        &pending.code,
        now,
    )
    .expect("issue");
    (issued.surface_id, issued.token)
}

/// One controllable in-memory reader.
#[derive(Clone)]
struct TestReader {
    state: Arc<(Mutex<VecDeque<u8>>, Condvar)>,
    closed: Arc<AtomicBool>,
}

impl TestReader {
    fn new() -> Self {
        Self {
            state: Arc::new((Mutex::new(VecDeque::new()), Condvar::new())),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn push(&self, frame: &AgentFrame) {
        let mut line = serde_json::to_vec(frame).expect("frame JSON");
        line.push(b'\n');
        let (queue, ready) = &*self.state;
        let mut queue = queue.lock().expect("input lock");
        queue.extend(line);
        ready.notify_all();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let (_, ready) = &*self.state;
        ready.notify_all();
    }
}

impl Read for TestReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let (queue, ready) = &*self.state;
        let mut queue = queue.lock().expect("input lock");
        while queue.is_empty() && !self.closed.load(Ordering::SeqCst) {
            queue = ready.wait(queue).expect("input wait");
        }
        if queue.is_empty() {
            return Ok(0);
        }
        let count = buf.len().min(queue.len());
        for slot in buf.iter_mut().take(count) {
            *slot = queue.pop_front().expect("queued byte");
        }
        Ok(count)
    }
}

/// One shared writer that tests can inspect without consuming it.
#[derive(Clone, Default)]
struct TestWriter {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl TestWriter {
    fn frames(&self) -> Vec<AgentFrame> {
        let bytes = self.bytes.lock().expect("output lock");
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn wait_frame_after(&self, start: usize, predicate: impl Fn(&AgentFrame) -> bool, timeout: Duration) -> AgentFrame {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(frame) = self.frames().into_iter().skip(start).find(|frame| predicate(frame)) {
                return frame;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a frame; saw {:?}",
                self.frames()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Write for TestWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.bytes.lock().expect("output lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One running gateway connection.
struct Gateway {
    input: TestReader,
    output: TestWriter,
    closed: bool,
    handle: Option<JoinHandle<Result<GatewayOutcome, CoreError>>>,
}

impl Gateway {
    fn start(root: &Path, clock: Arc<FakeClock>) -> Self {
        let input = TestReader::new();
        let output = TestWriter::default();
        let log = Arc::new(MemoryLog::new());
        let deps = test_deps(root, clock, log);
        let store = deps.open_store().expect("bound store");
        let reader = BufReader::new(input.clone());
        let writer = output.clone();
        let options = GatewayOptions {
            home_id: "home-1".to_owned(),
            heartbeat_secs: 10,
            max_frame_bytes: 1024 * 1024,
            handshake_timeout: Duration::from_secs(2),
        };
        let handle = thread::spawn(move || gateway::serve_with_options(&store, &deps, reader, writer, options));
        Self {
            input,
            output,
            closed: false,
            handle: Some(handle),
        }
    }

    fn send(&self, frame: &AgentFrame) {
        self.input.push(frame);
    }

    fn expect_after(&self, start: usize, predicate: impl Fn(&AgentFrame) -> bool) -> AgentFrame {
        self.output.wait_frame_after(start, predicate, Duration::from_secs(30))
    }

    fn frame_count(&self) -> usize {
        self.output.frames().len()
    }

    fn finish(mut self) -> Result<GatewayOutcome, CoreError> {
        self.input.close();
        self.closed = true;
        self.handle
            .take()
            .expect("gateway thread")
            .join()
            .expect("gateway thread panicked")
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if !self.closed {
            self.input.close();
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

fn hello(name: &NodeName, key: &SigningKey) -> AgentFrame {
    AgentFrame::AgentHello {
        node: name.clone(),
        key_id: public_hex(key),
        agent_version: "0.3.0".to_owned(),
        os: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        labels: vec!["test".to_owned()],
        capabilities: capabilities(),
    }
}

fn authenticate(gateway: &Gateway, name: &NodeName, key: &SigningKey) {
    gateway.send(&hello(name, key));
    let AgentFrame::HomeChallenge {
        nonce,
        home_id,
        connection_id,
        ..
    } = gateway.expect_after(0, |frame| matches!(frame, AgentFrame::HomeChallenge { .. }))
    else {
        panic!("expected HomeChallenge");
    };
    let signature = signature_hex(key, &nonce, &home_id, &connection_id);
    gateway.send(&AgentFrame::AgentAuth { signature });
    gateway.expect_after(0, |frame| matches!(frame, AgentFrame::HomeWelcome { .. }));
}

fn turn_frame(
    surface: &SurfaceId,
    session: &SessionId,
    native_id: &str,
    state: SurfaceTurnState,
    at: Timestamp,
) -> AgentFrame {
    AgentFrame::SurfaceTurn(SurfaceTurn {
        surface: surface.clone(),
        session: session.clone(),
        native_id: native_id.to_owned(),
        state,
        at,
    })
}

fn event_frame(surface: &SurfaceId, session: &SessionId, native_id: &str, body: EventBody) -> AgentFrame {
    AgentFrame::SurfaceEvent(SurfaceEvent {
        surface: surface.clone(),
        session: session.clone(),
        native_id: native_id.to_owned(),
        event: body,
    })
}

fn expect_ack(gateway: &Gateway, start: usize) -> (u64, bool) {
    let AgentFrame::IngestAck { seq, duplicate, .. } =
        gateway.expect_after(start, |frame| matches!(frame, AgentFrame::IngestAck { .. }))
    else {
        panic!("expected IngestAck");
    };
    (seq.expect("accepted event has a seq"), duplicate)
}

/// Reads the session tail and writes each event exactly as `stackspirit --json session
/// tail <id>` does: `serde_json::to_string(&EventEnvelope)` one line per event.
fn session_tail_json(root: &Path, session: &SessionId) -> Vec<serde_json::Value> {
    SessionLog::open_read(&NodePaths::new(root), session)
        .expect("open session log")
        .read_all()
        .expect("read session log")
        .iter()
        .map(|event| {
            let line = serde_json::to_string(event).expect("tail event JSON");
            serde_json::from_str(&line).expect("tail event value")
        })
        .collect()
}

fn event_text(event: &serde_json::Value) -> Option<&str> {
    event
        .get("payload")
        .and_then(|payload| payload.get("text"))
        .and_then(serde_json::Value::as_str)
}

fn find_text<'a>(tail: &'a [serde_json::Value], text: &str) -> &'a serde_json::Value {
    tail.iter()
        .find(|event| event_text(event) == Some(text))
        .unwrap_or_else(|| panic!("event {text:?} is missing from the tail: {tail:?}"))
}

#[test]
fn desktop_turn_and_reply_mirror_into_the_home_tail_with_desktop_origin() {
    let key = signing_key();
    let node = node_name("macbook");
    let home = TempDir::new().expect("temp home");
    let clock = Arc::new(FakeClock::at(ts()));
    activate(home.path(), &clock, &node, &key);
    let store = test_store(home.path(), &clock);
    let session = seed_session(home.path(), &store, &node, SESSION, &clock);

    // StackSpirit Desktop on this same authenticated node owns the live lease.
    let desktop = desktop_surface(&node, &session, clock.now());
    own_session(&store, &session, &desktop, clock.now());
    store
        .set_surface_label(&desktop.id, Some("StackSpirit Desktop · macbook"))
        .expect("desktop label");

    // The co-located paired bridge is a separate surface on the same node.
    let (bridge, _bridge_token) = pair_bridge_surface(&store, &node, &session, clock.now());
    assert_ne!(bridge, desktop.id, "the bridge and Desktop are distinct surfaces");

    let gateway = Gateway::start(home.path(), clock.clone());
    authenticate(&gateway, &node, &key);

    let start = gateway.frame_count();
    gateway.send(&turn_frame(
        &bridge,
        &session,
        "desktop-turn-1",
        SurfaceTurnState::Started,
        clock.now(),
    ));
    let (turn_started_seq, duplicate) = expect_ack(&gateway, start);
    assert!(!duplicate);

    let start = gateway.frame_count();
    gateway.send(&event_frame(
        &bridge,
        &session,
        "desktop-user-1",
        EventBody::UserMessage(UserMessage {
            text: "hello from StackSpirit Desktop".to_owned(),
            attachments: Vec::new(),
            note: None,
        }),
    ));
    let (user_seq, duplicate) = expect_ack(&gateway, start);
    assert!(!duplicate);
    assert!(user_seq > turn_started_seq);

    let start = gateway.frame_count();
    gateway.send(&event_frame(
        &bridge,
        &session,
        "desktop-assistant-1",
        EventBody::AssistantMessage(AssistantMessage {
            text: "the mirrored reply".to_owned(),
        }),
    ));
    let (assistant_seq, duplicate) = expect_ack(&gateway, start);
    assert!(!duplicate);
    assert!(assistant_seq > user_seq, "the reply follows the user turn");

    let start = gateway.frame_count();
    gateway.send(&turn_frame(
        &bridge,
        &session,
        "desktop-turn-1-end",
        SurfaceTurnState::Ended,
        clock.now(),
    ));
    expect_ack(&gateway, start);

    // The same JSON the CLI prints for `--json session tail`.
    let tail = session_tail_json(home.path(), &session);
    let seqs: Vec<u64> = tail
        .iter()
        .map(|event| event["seq"].as_u64().expect("event seq"))
        .collect();
    assert!(
        seqs.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the Home tail is gapless: {seqs:?}"
    );
    assert!(
        seqs.contains(&user_seq) && seqs.contains(&assistant_seq),
        "both acknowledged events are in the tail"
    );

    let user = find_text(&tail, "hello from StackSpirit Desktop");
    let assistant = find_text(&tail, "the mirrored reply");
    assert_eq!(user["type"], "user.message");
    assert_eq!(user["actor"], "user");
    assert_eq!(assistant["type"], "assistant.message");
    assert_eq!(assistant["actor"], "assistant");
    assert!(
        user["seq"].as_u64().expect("user seq") < assistant["seq"].as_u64().expect("assistant seq"),
        "user turn precedes the assistant reply"
    );

    // Persisted event metadata names the Desktop node and its OpenCode harness, never
    // Antigravity or Claude Code. The persisted owner row names the Desktop surface,
    // holder and app that authorised the write.
    for event in [user, assistant] {
        assert_eq!(event["source"]["node"], "macbook");
        assert_eq!(event["source"]["harness"], "opencode");
        let text = serde_json::to_string(event).expect("event JSON").to_ascii_lowercase();
        assert!(!text.contains("antigravity"), "{text}");
        assert!(!text.contains("claude"), "{text}");
    }
    let owner = store
        .session_owner(&session, clock.now())
        .expect("owner lookup")
        .expect("live owner");
    assert_eq!(owner.surface_id.as_ref(), Some(&desktop.id));
    assert_eq!(owner.holder, DESKTOP_HOLDER);
    assert_eq!(owner.kind, SurfaceKind::Desktop);
    assert_eq!(owner.label.as_deref(), Some("StackSpirit Desktop · macbook"));
    let desktop_row = store.surface_by_id(&desktop.id).expect("lookup").expect("row");
    assert_eq!(desktop_row.kind, SurfaceKind::Desktop);
    assert_eq!(desktop_row.node, node);
    assert_eq!(desktop_row.holder, DESKTOP_HOLDER);
    assert_eq!(desktop_row.app.as_deref(), Some(DESKTOP_APP));
    assert_eq!(desktop_row.metadata["session"], SESSION);

    // Negative: Antigravity takes the lease. The bridge is fenced with `LeaseRevoked`,
    // and its next event is not appended until Desktop retakes the lease.
    let antigravity = antigravity_surface(&node, &session, clock.now());
    own_session(&store, &session, &antigravity, clock.now());
    let before = session_tail_json(home.path(), &session).len();
    let start = gateway.frame_count();
    gateway.send(&event_frame(
        &bridge,
        &session,
        "desktop-user-fenced",
        EventBody::UserMessage(UserMessage {
            text: "this must not reach the Home DB".to_owned(),
            attachments: Vec::new(),
            note: None,
        }),
    ));
    let AgentFrame::LeaseRevoked { holder, reason } =
        gateway.expect_after(start, |frame| matches!(frame, AgentFrame::LeaseRevoked { .. }))
    else {
        panic!("expected LeaseRevoked");
    };
    assert_eq!(holder, "antigravity");
    assert!(reason.contains("antigravity"), "{reason}");
    let fenced = session_tail_json(home.path(), &session);
    assert_eq!(fenced.len(), before, "a fenced event writes nothing");
    assert!(
        !fenced
            .iter()
            .any(|event| event_text(event) == Some("this must not reach the Home DB")),
        "the fenced user turn is absent"
    );

    // Desktop re-acquires the lease; the same bridge may mirror again.
    own_session(&store, &session, &desktop, clock.now());
    assert_eq!(
        store
            .session_owner(&session, clock.now())
            .expect("owner lookup")
            .expect("owner")
            .surface_id
            .as_ref(),
        Some(&desktop.id),
        "Desktop holds the lease again"
    );

    let start = gateway.frame_count();
    gateway.send(&turn_frame(
        &bridge,
        &session,
        "desktop-turn-2",
        SurfaceTurnState::Started,
        clock.now(),
    ));
    expect_ack(&gateway, start);
    let start = gateway.frame_count();
    gateway.send(&event_frame(
        &bridge,
        &session,
        "desktop-user-2",
        EventBody::UserMessage(UserMessage {
            text: "back on the Desktop lease".to_owned(),
            attachments: Vec::new(),
            note: None,
        }),
    ));
    let (retaken_seq, duplicate) = expect_ack(&gateway, start);
    assert!(!duplicate);
    let start = gateway.frame_count();
    gateway.send(&turn_frame(
        &bridge,
        &session,
        "desktop-turn-2-end",
        SurfaceTurnState::Ended,
        clock.now(),
    ));
    expect_ack(&gateway, start);

    let tail = session_tail_json(home.path(), &session);
    let retaken = find_text(&tail, "back on the Desktop lease");
    assert_eq!(retaken["seq"].as_u64(), Some(retaken_seq));
    assert!(
        retaken_seq > assistant_seq,
        "the retaken turn is newer than the first reply"
    );
    assert_eq!(retaken["source"]["node"], "macbook");
    assert_eq!(retaken["source"]["harness"], "opencode");
    assert_eq!(
        store
            .session_owner(&session, clock.now())
            .expect("owner lookup")
            .expect("owner")
            .kind,
        SurfaceKind::Desktop
    );

    gateway.finish().expect("gateway");
}
