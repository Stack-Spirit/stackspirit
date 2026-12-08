//! Surface lease and takeover tests. Hermetic: a temporary node home, a fake clock, fake
//! adapters and no harness process. Spec: `docs/design/v0.2/home-and-surfaces.md` §7.3
//! and the surface lease tests in §15.

mod support;

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use stackspirit_core::session::remote::{IngestGrant, IngestSession};
use stackspirit_core::session::service::SessionService;
use stackspirit_core::surface::lease::{
    ABANDONED_AFTER, AcquireLease, HEARTBEAT_INTERVAL, LeaseGuard, STALE_AFTER, TakeoverConfirmation, check_lease_with,
    revocation_ack_for, takeover_confirmation,
};
use stackspirit_core::surface::takeover::takeover_confirmed;
use stackspirit_core::{AdapterRegistry, CoreError, Deps};
use stackspirit_protocol::{
    Actor, AssistantMessage, AttachAction, Clock, Cost, EventBody, EventSource, EventType, Executor, FakeClock,
    HarnessKind, IngestAck, MemoryLog, NewSession, Node, NodeName, RemoteLine, Run, RunId, RunPurpose, RunRole,
    SessionId, SessionRole, SessionState, Surface, SurfaceId, SurfaceKind, SwitchReason, SwitchState, Timestamp,
};
use stackspirit_store::session_log::{NewEvent, SessionLog, index_row};
use stackspirit_store::{NodePaths, Store, StoreError, hash_lease_token};
use stackspirit_tmux::fake::FakeWindows;
use support::fake_adapter::FakeAdapter;
use support::fake_git::FakeGit;
use tempfile::{TempDir, tempdir};

fn ts() -> Timestamp {
    Timestamp::parse("2026-11-08T18:00:00Z").expect("test timestamp")
}

fn opencode() -> Executor {
    Executor::parse("opencode:deepseek/deepseek-flash#max").expect("opencode executor")
}

fn local() -> NodeName {
    NodeName::parse("local").expect("node name")
}

fn config_for(tmp: &Path) -> stackspirit_protocol::StackspiritConfig {
    let mut config = stackspirit_protocol::StackspiritConfig::with_defaults_for_tests();
    let project = tmp.join("project");
    std::fs::create_dir_all(&project).expect("project dir");
    config.project.path = Some(project.to_string_lossy().into_owned());
    config.capsule.executor = Some(opencode());
    config
}

fn deps_with_clock(tmp: &TempDir, registry: AdapterRegistry, clock: FakeClock) -> Deps {
    let paths = NodePaths::new(tmp.path().join("node"));
    paths.ensure().expect("node paths");
    Deps {
        paths,
        config: Arc::new(config_for(tmp.path())),
        node: local(),
        clock: Arc::new(clock),
        log: Arc::new(MemoryLog::new()),
        adapters: Arc::new(registry),
        windows: Arc::new(FakeWindows::new()),
        git: Arc::new(FakeGit::new()),
        cmd: Arc::new(stackspirit_core::SystemRunner),
        rng: Arc::new(stackspirit_core::FixedRng(0)),
    }
}

fn deps(tmp: &TempDir, clock: &FakeClock) -> Deps {
    let adapter = FakeAdapter::from_bodies(
        HarnessKind::Opencode,
        ts(),
        vec![EventBody::AssistantMessage(AssistantMessage {
            text: serde_json::json!({
                "intent": "continue the session",
                "constraints": [],
                "decisions": [],
                "state": {"done": [], "in_progress": [], "blocked": [], "next_steps": ["keep going"]},
                "files": [],
                "gotchas": [],
                "open_questions": []
            })
            .to_string(),
        })],
    );
    deps_with_clock(
        tmp,
        AdapterRegistry::new().with("opencode", Arc::new(adapter)),
        clock.clone(),
    )
}

fn create_session(service: &SessionService, tmp: &TempDir, executor: Option<Executor>) -> SessionId {
    service
        .create_session(NewSession {
            project: None,
            job_id: None,
            role: SessionRole::Worker,
            title: "surface lease".to_owned(),
            cwd: tmp.path().join("project"),
            parent: None,
            executor,
        })
        .expect("create session")
}

fn surface(kind: SurfaceKind, holder: &str, now: Timestamp) -> Surface {
    Surface {
        id: SurfaceId::new(),
        kind,
        node: local(),
        holder: holder.to_owned(),
        app: None,
        cwd: None,
        metadata: serde_json::json!({}),
        created_at: now,
        last_seen_at: now,
    }
}

fn acquire(deps: &Deps, store: &Store, session: &SessionId, surface: &Surface) -> Result<LeaseGuard, CoreError> {
    LeaseGuard::acquire(
        deps,
        store,
        &AcquireLease {
            session: session.clone(),
            surface: surface.clone(),
            takeover: false,
        },
    )
}

fn read_events(deps: &Deps, session: &SessionId) -> Vec<stackspirit_protocol::EventEnvelope> {
    SessionLog::open_read(&deps.paths, session)
        .expect("open log")
        .read_all()
        .expect("read log")
}

fn append_note(deps: &Deps, session: &SessionId, text: &str) {
    let store = deps.open_store().expect("store");
    let log = SessionLog::open(&deps.paths, session, deps.clock.clone()).expect("log");
    let appended = log
        .append(NewEvent {
            actor: Actor::System,
            source: EventSource {
                harness: HarnessKind::Stackspirit,
                model: None,
                node: Some(local()),
                native_session_id: None,
            },
            body: EventBody::Note(stackspirit_protocol::Note { text: text.to_owned() }),
            raw: None,
            ts: None,
        })
        .expect("append note");
    store.index_event(&index_row(&appended)).expect("index note");
    log.sync().expect("sync note");
}

fn token_of(store: &Store, session: &SessionId) -> String {
    store.lease(session).expect("lease").expect("held lease").token
}

fn open_run(session: &SessionId) -> Run {
    Run {
        id: RunId::new(),
        job_id: None,
        session_id: Some(session.clone()),
        role: RunRole::Worker,
        purpose: RunPurpose::Start,
        profile: None,
        rung: 0,
        executor: Some(opencode()),
        provider: Some("deepseek".to_owned()),
        node: local(),
        native_session_id: None,
        pid: None,
        window: None,
        cwd: None,
        started_at: ts(),
        ended_at: None,
        exit_code: None,
        outcome: None,
        limit_kind: None,
        cost: Cost::unknown(),
        detail: String::new(),
    }
}

fn frame_line(frame: &RemoteLine) -> String {
    format!("{}\n", serde_json::to_string(frame).expect("frame JSON"))
}

fn parse_acks(bytes: &[u8]) -> Vec<IngestAck> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|line| serde_json::from_str(line).expect("ack JSON"))
        .collect()
}

#[test]
fn lease_acquire_is_one_holder() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");

    let first = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &first).expect("first lease");
    let lease = store.lease(&session).expect("lease").expect("held");
    assert_eq!(lease.holder, "laptop");
    assert_eq!(lease.surface_kind, SurfaceKind::Chat);
    assert_eq!(lease.surface_id.as_ref(), Some(&first.id));
    assert_eq!(lease.token.len(), 64, "the row stores the SHA-256 hash");
    assert_eq!(lease.token, hash_lease_token(guard.token()));
    assert_ne!(guard.token(), lease.token, "the plaintext token is not stored");

    let second = surface(SurfaceKind::Opencode, "phone", ts());
    let error = match acquire(&deps, &store, &session, &second) {
        Ok(_) => panic!("second surface must be refused"),
        Err(error) => error,
    };
    match error {
        CoreError::Store(StoreError::Conflict(text)) => {
            assert!(text.contains("laptop"), "conflict names the holder: {text}");
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    let leases = store.list_leases().expect("leases");
    assert_eq!(leases.len(), 1, "one row per session");
    assert_eq!(
        leases[0].token, lease.token,
        "a refused acquire must not replace the token"
    );

    guard.release().expect("release");
    assert!(store.lease(&session).expect("lease").is_none());
}

#[test]
fn heartbeat_keeps_lease_live() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");
    let acquired = store.lease(&session).expect("lease").expect("held").heartbeat_at;

    clock.advance(HEARTBEAT_INTERVAL);
    std::thread::sleep(HEARTBEAT_INTERVAL + Duration::from_secs(2));

    let lease = store.lease(&session).expect("lease").expect("heartbeat kept it");
    assert!(
        lease.heartbeat_at > acquired,
        "the guard thread must advance heartbeat_at beyond the acquisition time"
    );
    assert!(
        ts().plus(STALE_AFTER) > lease.heartbeat_at,
        "the lease is still inside the stale window"
    );
    guard.release().expect("release");
}

#[test]
fn stale_lease_free_after_sixty_seconds() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let old_guard = acquire(&deps, &store, &session, &old).expect("old lease");

    clock.advance(STALE_AFTER + Duration::from_secs(1));
    let new = surface(SurfaceKind::Opencode, "phone", clock.now());
    let new_guard = acquire(&deps, &store, &session, &new).expect("stale lease is free");

    let lease = store.lease(&session).expect("lease").expect("held");
    assert_eq!(lease.holder, "phone");
    assert_eq!(hash_lease_token(new_guard.token()), lease.token);
    let notes: Vec<String> = read_events(&deps, &session)
        .into_iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|note| note == "stale surface laptop replaced"),
        "the replacement is recorded: {notes:?}"
    );

    old_guard.release().expect("release old");
    new_guard.release().expect("release new");
}

#[test]
fn takeover_cuts_old_surface_within_two_seconds() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    // Pre-attach session: no executor, so the takeover is the note-only path.
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &old).expect("old lease");
    let old_token = guard.token().to_owned();

    let phone = surface(SurfaceKind::Chat, "phone", clock.now());
    let started = Instant::now();
    let report = stackspirit_core::takeover(&deps, &store, &session, &phone, clock.now()).expect("takeover");
    let elapsed = started.elapsed();

    assert!(elapsed < Duration::from_secs(2), "takeover took {elapsed:?}");
    assert_eq!(report.previous.as_deref(), Some("laptop"));
    assert!(!report.drained);
    assert_eq!(report.capsule_id, None);
    assert!(
        check_lease_with(&store, &session, Some(&old_token)).is_err(),
        "the old surface is cut off immediately"
    );
    let current = store.lease(&session).expect("lease").expect("held");
    assert_eq!(current.holder, "phone", "the new surface holds the live lease");
    assert_eq!(current.token.len(), 64);
    assert_ne!(current.token, old_token.as_str());
}

#[test]
fn lease_revoked_is_pushed_within_2s() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &old).expect("old lease");
    let old_token = guard.token().to_owned();
    store
        .set_session_state(&session, SessionState::Running, Some(&opencode()))
        .expect("mark running");
    let run = open_run(&session);
    store.insert_run(&run).expect("run row");
    let mut ingest = IngestSession::begin(
        &deps,
        &store,
        &IngestGrant {
            session: session.clone(),
            lease: String::new(),
            run: run.id.clone(),
        },
    )
    .expect("ingest");
    let mut acks = Vec::new();
    let hello = RemoteLine::Hello {
        session_id: session.clone(),
        run_id: run.id.clone(),
        executor: opencode().to_string(),
        node: local(),
        spool_id: "test-spool".to_owned(),
        lease: old_token.clone(),
    };
    assert!(!ingest.line(&frame_line(&hello), &mut acks).expect("hello"));

    // The takeover command is a separate process in production; the shared lease row is
    // the only signal. Run it on another thread with its own store handle.
    let child_deps = deps.clone();
    let child_session = session.clone();
    let child_clock = clock.clone();
    let phone = surface(SurfaceKind::Chat, "phone", clock.now());
    let started = Instant::now();
    let takeover_thread = std::thread::spawn(move || {
        let store = child_deps.open_store().expect("child store");
        stackspirit_core::takeover(&child_deps, &store, &child_session, &phone, child_clock.now())
    });
    let moved = Instant::now() + Duration::from_secs(2);
    loop {
        let lease = store.lease(&session).expect("lease");
        if lease.as_ref().is_some_and(|lease| lease.holder == "phone") {
            break;
        }
        assert!(Instant::now() < moved, "the lease did not move within two seconds");
        std::thread::sleep(Duration::from_millis(10));
    }

    // The next heartbeat is the old ingest's poll of the shared row.
    let heartbeat = RemoteLine::Heartbeat { at: clock.now() };
    assert!(
        ingest.line(&frame_line(&heartbeat), &mut acks).expect("heartbeat"),
        "a revoked ingest stops reading"
    );
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "LeaseRevoked took {elapsed:?}");
    let parsed = parse_acks(&acks);
    assert_eq!(parsed.len(), 1, "exactly one lease-revoked acknowledgement");
    match &parsed[0] {
        IngestAck::LeaseRevoked {
            by,
            reason,
            at,
            last_seq,
        } => {
            assert_eq!(by, "phone");
            assert!(
                reason.starts_with("ownership_conflict: session taken over by"),
                "the revocation is the ownership_conflict stop notice: {reason}"
            );
            assert_eq!(*at, ts());
            assert!(*last_seq >= 1, "last_seq names the last appended event");
        }
        other => panic!("expected LeaseRevoked, got {other:?}"),
    }
    let before = read_events(&deps, &session).len();
    assert!(
        ingest
            .line(&frame_line(&RemoteLine::Heartbeat { at: clock.now() }), &mut acks)
            .expect("second heartbeat")
    );
    assert_eq!(read_events(&deps, &session).len(), before, "no event after revocation");

    // Release the ingest log writer so the switch drain can finish and write the note.
    ingest.finish().expect("finish ingest");
    let report = takeover_thread.join().expect("takeover thread").expect("takeover");
    assert!(report.drained);
}

#[test]
fn takeover_drains_and_writes_capsule() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &old).expect("old lease");
    let old_token = guard.token().to_owned();
    store
        .set_session_state(&session, SessionState::Running, Some(&opencode()))
        .expect("mark running");

    let child_deps = deps.clone();
    let child_session = session.clone();
    let child_clock = clock.clone();
    let phone = surface(SurfaceKind::Chat, "phone", clock.now());
    let takeover_thread = std::thread::spawn(move || {
        let store = child_deps.open_store().expect("child store");
        stackspirit_core::takeover(&child_deps, &store, &child_session, &phone, child_clock.now())
    });

    // A live takeover cuts the old token off while the switch drain is still running.
    let cutoff = Instant::now();
    loop {
        match check_lease_with(&store, &session, Some(&old_token)) {
            Err(_) => break,
            Ok(()) => {
                assert!(
                    cutoff.elapsed() < Duration::from_secs(2),
                    "the old token was still valid after {:?}",
                    cutoff.elapsed()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    assert!(
        cutoff.elapsed() < Duration::from_secs(2),
        "the cut-off took {:?}",
        cutoff.elapsed()
    );

    let report = takeover_thread.join().expect("takeover thread").expect("takeover");

    assert!(report.drained, "a running turn is drained before the handoff");
    let capsule = report.capsule_id.expect("switch writes a capsule");
    assert_eq!(
        store
            .latest_capsule(&session)
            .expect("latest capsule")
            .expect("capsule")
            .capsule_id,
        capsule
    );
    let switches = store.list_switches(&session).expect("switches");
    assert_eq!(switches.len(), 1);
    assert_eq!(switches[0].reason, SwitchReason::Takeover);
    let events = read_events(&deps, &session);
    assert!(
        events.iter().any(|event| matches!(
            event.body(),
            Ok(EventBody::TurnEnded(payload))
                if payload.stop_reason == stackspirit_protocol::StopReason::Interrupted
        )),
        "the interrupted turn is closed in the log"
    );
    assert!(
        events.iter().any(|event| event.event_type == EventType::Capsule),
        "the handoff capsule is in the log"
    );
    assert!(
        check_lease_with(&store, &session, Some(&old_token)).is_err(),
        "the old surface is read-only after the drain"
    );
}

#[test]
fn takeover_before_first_executor_writes_note_only() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let _guard = acquire(&deps, &store, &session, &old).expect("old lease");

    let phone = surface(SurfaceKind::Chat, "phone", clock.now());
    let report = stackspirit_core::takeover(&deps, &store, &session, &phone, clock.now()).expect("takeover");

    assert_eq!(report.previous.as_deref(), Some("laptop"));
    assert!(!report.drained);
    assert_eq!(report.capsule_id, None);
    assert!(
        store.list_switches(&session).expect("switches").is_empty(),
        "a pre-attach session has no valid switch target"
    );
    assert!(store.latest_capsule(&session).expect("capsule").is_none());
    let notes: Vec<String> = read_events(&deps, &session)
        .into_iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect();
    assert!(
        notes
            .iter()
            .any(|note| note.starts_with("taken over by phone at ") && note.contains("from laptop")),
        "the note records the old and new holder: {notes:?}"
    );
}

#[test]
fn follow_mode_prints_new_events_and_refuses_writes() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &old).expect("old lease");
    let old_token = guard.token().to_owned();

    let phone = surface(SurfaceKind::Chat, "phone", clock.now());
    stackspirit_core::takeover(&deps, &store, &session, &phone, clock.now()).expect("takeover");
    let after = SessionLog::open_read(&deps.paths, &session)
        .expect("log")
        .last_seq()
        .expect("last seq");
    append_note(&deps, &session, "new event for the follower");

    let fresh = SessionLog::open_read(&deps.paths, &session)
        .expect("log")
        .read_from(after, None)
        .expect("read new events");
    assert_eq!(fresh.len(), 1);
    assert!(matches!(
        fresh[0].body(),
        Ok(EventBody::Note(note)) if note.text == "new event for the follower"
    ));
    assert!(
        check_lease_with(&store, &session, Some(&old_token)).is_err(),
        "follow mode cannot write"
    );
    let current = store.lease(&session).expect("lease").expect("held");
    assert_eq!(current.holder, "phone");
    assert_eq!(current.token.len(), 64);
}

#[test]
fn lease_check_rejects_wrong_token() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");

    assert!(
        check_lease_with(&store, &session, Some("no-lease-yet")).is_ok(),
        "a job session without a lease passes"
    );
    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");
    assert!(check_lease_with(&store, &session, Some(guard.token())).is_ok());
    assert!(
        check_lease_with(&store, &session, None).is_err(),
        "no token against an owned session is the read-only refusal"
    );

    let error = check_lease_with(&store, &session, Some("wrong-token")).expect_err("wrong token");
    match error {
        CoreError::Refused(text) => {
            assert!(text.contains("read-only"), "refusal explains the state: {text}");
            assert!(text.contains("laptop"), "refusal names the holder: {text}");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    guard.release().expect("release");
    assert!(
        check_lease_with(&store, &session, Some("wrong-token")).is_ok(),
        "without a lease the session is a job session again"
    );
}

#[test]
fn lease_sweep_drops_dead_surface() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let _guard = acquire(&deps, &store, &session, &target).expect("lease");

    // Stale (60 s) is not abandoned: the row stays recorded.
    clock.advance(STALE_AFTER + Duration::from_secs(1));
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("sweep"),
        0
    );
    assert!(store.lease(&session).expect("lease").is_some(), "stale stays recorded");
    clock.advance(ABANDONED_AFTER);
    let dropped = stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("sweep");
    assert_eq!(dropped, 1);
    assert!(store.lease(&session).expect("lease").is_none());
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("second sweep"),
        0
    );
}

/// Reader that yields queued bytes, then waits for more until the sender hangs up.
struct ChannelReader {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    buf: std::collections::VecDeque<u8>,
}

impl std::io::Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.buf.is_empty() {
            match self.rx.recv() {
                Ok(bytes) => self.buf.extend(bytes),
                Err(_) => return Ok(0),
            }
        }
        let count = out.len().min(self.buf.len());
        for slot in out.iter_mut().take(count) {
            *slot = self.buf.pop_front().expect("queued byte");
        }
        Ok(count)
    }
}

/// Writer whose bytes the test can read while the gateway still runs.
#[derive(Clone, Default)]
struct SharedWriter(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("writer lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Serves one real gateway connection for the enrolled `local` node: handshake, one
/// `Heartbeat` frame, then hang-up. Returns once the gateway has handled the heartbeat.
fn drive_heartbeat(deps: &Deps, store: &Store, clock: &FakeClock) {
    use ed25519_dalek::{Signer, SigningKey};
    use stackspirit_core::agent::gateway::{self, GatewayOptions, GatewayOutcome};
    use stackspirit_core::agent::{EnrollRequest, auth, create_pending, redeem};
    use stackspirit_protocol::{AgentCapabilities, AgentCapacity, AgentFrame};

    let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let key = SigningKey::from_bytes(&[9_u8; 32]);
    let capabilities = AgentCapabilities {
        os: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        agent_version: "0.3.0".to_owned(),
        harnesses: std::collections::BTreeMap::new(),
        git_version: None,
        labels: Vec::new(),
        secret_names: Vec::new(),
        projects: Vec::new(),
    };
    let pending = create_pending(store, &local(), &[], clock.now()).expect("pending node");
    redeem(
        store,
        &EnrollRequest {
            code: pending.code,
            public_key: hex(key.verifying_key().as_bytes()),
            agent_version: "0.3.0".to_owned(),
            capabilities: capabilities.clone(),
            paths: Vec::new(),
        },
        clock.now(),
    )
    .expect("redeem");

    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let send = |tx: &std::sync::mpsc::Sender<Vec<u8>>, frame: &AgentFrame| {
        let mut line = serde_json::to_vec(frame).expect("frame json");
        line.push(b'\n');
        tx.send(line).expect("send frame");
    };
    let output = SharedWriter::default();
    let reader = std::io::BufReader::new(ChannelReader {
        rx,
        buf: std::collections::VecDeque::new(),
    });
    let options = GatewayOptions {
        home_id: "home-1".to_owned(),
        heartbeat_secs: 10,
        max_frame_bytes: 1024 * 1024,
        handshake_timeout: Duration::from_secs(30),
    };
    let frames = |output: &SharedWriter| -> Vec<AgentFrame> {
        let bytes = output.0.lock().expect("writer lock").clone();
        String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    let wait_for = |output: &SharedWriter, predicate: &dyn Fn(&AgentFrame) -> bool| -> AgentFrame {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(frame) = frames(output).into_iter().find(|frame| predicate(frame)) {
                return frame;
            }
            assert!(Instant::now() < deadline, "timed out waiting for a gateway frame");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    std::thread::scope(|scope| {
        let writer = output.clone();
        let gateway_deps = deps.clone();
        let handle = scope.spawn(move || {
            // `Store` is not `Sync`: the gateway thread opens its own handle on the same home.
            let gateway_store = gateway_deps.open_store().expect("gateway store");
            gateway::serve_with_options(&gateway_store, &gateway_deps, reader, writer, options)
        });
        send(
            &tx,
            &AgentFrame::AgentHello {
                node: local(),
                key_id: hex(key.verifying_key().as_bytes()),
                agent_version: "0.3.0".to_owned(),
                os: "linux".to_owned(),
                arch: "x86_64".to_owned(),
                labels: Vec::new(),
                capabilities,
            },
        );
        let AgentFrame::HomeChallenge {
            nonce,
            home_id,
            connection_id,
            ..
        } = wait_for(&output, &|frame| matches!(frame, AgentFrame::HomeChallenge { .. }))
        else {
            panic!("expected HomeChallenge");
        };
        let signature = hex(&key
            .sign(&auth::handshake_payload(&nonce, &home_id, &connection_id))
            .to_bytes());
        send(&tx, &AgentFrame::AgentAuth { signature });
        wait_for(&output, &|frame| matches!(frame, AgentFrame::HomeWelcome { .. }));
        send(
            &tx,
            &AgentFrame::Heartbeat {
                at: clock.now(),
                capacity: AgentCapacity {
                    cpu_cores: 4,
                    load1: 0.1,
                    mem_total_bytes: 1024,
                    mem_free_bytes: 512,
                    disk_free_bytes: 1024,
                    busy_slots: 0,
                    max_slots: 2,
                    on_battery: Some(false),
                    thermal_state: Some("nominal".to_owned()),
                },
                pending_spool_bytes: 0,
            },
        );
        // Hanging up after the heartbeat makes the gateway finish its frame before it closes.
        drop(tx);
        let outcome = handle.join().expect("gateway thread").expect("gateway result");
        assert!(matches!(outcome, GatewayOutcome::Closed { node: Some(_) }));
    });
}

#[test]
fn agent_heartbeat_renews_a_running_orchestrator_lease() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let mut row = store.session(&session).expect("read").expect("session");
    row.role = Some(SessionRole::Orchestrator);
    row.state = SessionState::Running;
    store.upsert_session(&row).expect("orchestrator row");
    let target = surface(SurfaceKind::Opencode, "macbook", ts());
    let _guard = acquire(&deps, &store, &session, &target).expect("lease");

    clock.advance(STALE_AFTER * 3);
    let now = clock.now();
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, now).expect("sweep"),
        0,
        "the running orchestrator's lease is never swept"
    );
    assert!(store.lease(&session).expect("lease").expect("kept").heartbeat_at < now);

    let owner = store.lease(&session).expect("lease").expect("kept");
    let before = owner.surface_id.clone();
    drive_heartbeat(&deps, &store, &clock);
    let renewed = store.lease(&session).expect("lease").expect("renewed");
    assert_eq!(renewed.heartbeat_at, now, "the Heartbeat frame refreshed the owner row");
    assert_eq!(renewed.surface_id, before, "the owner is unchanged");
    assert_eq!(renewed.surface_id.as_ref(), Some(&target.id));

    // Another node's agent, or a session that stopped running, renews nothing.
    let other = NodeName::parse("other").expect("node");
    assert_eq!(
        stackspirit_core::surface::lease::renew_running_orchestrator_leases(&store, &other, now).expect("renew"),
        0
    );
    row.state = SessionState::Idle;
    store.upsert_session(&row).expect("idle row");
    clock.advance(Duration::from_secs(5));
    assert_eq!(
        stackspirit_core::surface::lease::renew_running_orchestrator_leases(&store, &local(), clock.now())
            .expect("renew"),
        0
    );
}

#[test]
fn lease_sweep_does_not_drop_a_heartbeated_lease() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");

    clock.advance(STALE_AFTER + Duration::from_secs(1));
    let before = clock.now().minus(STALE_AFTER);
    let stale = store.stale_leases(before).expect("stale snapshot");
    assert_eq!(stale.len(), 1, "the row is stale at the snapshot");
    let token_hash = stale[0].token.clone();
    let token = guard.token().to_owned();

    // A heartbeat between the SELECT and the DELETE must keep the lease.
    assert!(store.heartbeat_lease(&session, &token, clock.now()).expect("heartbeat"));
    assert!(
        !store
            .release_stale_lease(&session, &token_hash, before)
            .expect("conditional release"),
        "the conditional delete must not remove a refreshed lease"
    );
    assert!(store.lease(&session).expect("lease").is_some());
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("sweep"),
        0,
        "a fresh heartbeat is not stale"
    );
}

#[test]
fn surface_store_crud_and_lease_token_checks() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");
    let token = guard.token().to_owned();

    let stored = store.surface(&target.id).expect("surface").expect("row");
    assert_eq!(stored.holder, "laptop");
    assert_eq!(stored.kind, SurfaceKind::Chat);
    assert_eq!(stored.node, local());

    assert!(
        !store
            .heartbeat_lease(&session, "wrong-token", ts())
            .expect("wrong heartbeat")
    );
    assert!(!store.release_lease(&session, "wrong-token").expect("wrong release"));
    assert!(
        store.lease(&session).expect("lease").is_some(),
        "a wrong token changes nothing"
    );
    assert!(
        store
            .heartbeat_lease(&session, &token, clock.now())
            .expect("right heartbeat")
    );

    assert!(store.delete_surface(&target.id).expect("delete surface"));
    assert!(store.surface(&target.id).expect("surface").is_none());
    assert!(
        store
            .lease(&session)
            .expect("lease")
            .expect("held")
            .surface_id
            .is_none(),
        "deleting the surface clears the lease reference"
    );
    assert!(!store.delete_surface(&target.id).expect("delete again"));
}

#[test]
fn takeover_switches_to_the_target_node() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");

    // A second node that is local to this test host: the switch probes it without SSH.
    let vps = NodeName::parse("vps").expect("vps node");
    store
        .upsert_node(&Node {
            name: vps.clone(),
            ssh_target: None,
            is_local: true,
            capabilities: serde_json::json!({}),
            last_seen_at: Some(clock.now()),
            created_at: clock.now(),
        })
        .expect("vps node row");

    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let old_guard = acquire(&deps, &store, &session, &old).expect("old lease");

    let mut phone = surface(SurfaceKind::Chat, "phone", clock.now());
    phone.node = vps.clone();
    let report = stackspirit_core::takeover(&deps, &store, &session, &phone, clock.now()).expect("takeover");

    assert_eq!(report.previous.as_deref(), Some("laptop"));
    let switches = store.list_switches(&session).expect("switches");
    assert_eq!(switches.len(), 1, "the executor switch is recorded");
    assert_eq!(
        switches[0].to_node, vps,
        "the switch target is the takeover surface's node, not the session row's node"
    );
    assert_eq!(switches[0].state, SwitchState::Completed);
    assert_eq!(
        store.require_session(&session).expect("session").node,
        local(),
        "the session log still belongs to its home node"
    );

    let events = read_events(&deps, &session);
    assert!(
        events.iter().any(|event| matches!(
            event.body(),
            Ok(EventBody::SessionExecutor(payload))
                if payload.action == AttachAction::Attach && payload.node == vps
        )),
        "the attach event names the target node"
    );

    old_guard.release().expect("release old");
}

#[test]
fn stale_acquire_boundary_is_exactly_sixty_seconds() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");

    let old = surface(SurfaceKind::Chat, "laptop", ts());
    let old_guard = acquire(&deps, &store, &session, &old).expect("old lease");
    let old_token = old_guard.token().to_owned();

    clock.advance(STALE_AFTER - Duration::from_millis(1));
    let not_yet = surface(SurfaceKind::Chat, "tablet", clock.now());
    match acquire(&deps, &store, &session, &not_yet) {
        Ok(_) => panic!("a lease 59.999 s old is still live"),
        Err(CoreError::Store(StoreError::Conflict(_))) => {}
        Err(other) => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(token_of(&store, &session), hash_lease_token(&old_token));

    clock.advance(Duration::from_millis(1));
    let exactly = surface(SurfaceKind::Chat, "phone", clock.now());
    let new_guard = acquire(&deps, &store, &session, &exactly).expect("exactly the long TTL is abandoned");

    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "phone");
    assert_eq!(hash_lease_token(new_guard.token()), token_of(&store, &session));
    let notes: Vec<String> = read_events(&deps, &session)
        .into_iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|note| note == "stale surface laptop replaced"),
        "the exact boundary records the stale replacement: {notes:?}"
    );

    old_guard.release().expect("release old");
    new_guard.release().expect("release new");
}

#[test]
fn sweep_boundary_is_exactly_the_abandoned_ttl() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");

    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");

    clock.advance(ABANDONED_AFTER - Duration::from_millis(1));
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("sweep"),
        0,
        "a lease just under the long TTL is kept"
    );
    assert!(store.lease(&session).expect("lease").is_some());

    clock.advance(Duration::from_millis(1));
    assert_eq!(
        stackspirit_core::surface::sweep_leases(&deps, &store, clock.now()).expect("sweep"),
        1,
        "exactly 60 s is stale"
    );
    assert!(store.lease(&session).expect("lease").is_none());

    guard.release().expect("release");
}

#[test]
fn concurrent_acquire_never_writes_a_losing_token() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");

    let contenders = 4;
    let rounds = 8;
    for round in 0..rounds {
        assert!(
            store.lease(&session).expect("lease").is_none(),
            "round {round} starts free"
        );
        let barrier = Arc::new(Barrier::new(contenders + 1));
        let done = Arc::new(AtomicUsize::new(0));
        let now = clock.now();
        let mut threads = Vec::new();
        for index in 0..contenders {
            let deps = deps.clone();
            let session = session.clone();
            let barrier = barrier.clone();
            let done = done.clone();
            threads.push(std::thread::spawn(move || {
                let store = deps.open_store().expect("contender store");
                let mut contender = surface(SurfaceKind::Chat, "contender", now);
                contender.holder = format!("surface-{round}-{index}");
                barrier.wait();
                let result = acquire(&deps, &store, &session, &contender);
                done.fetch_add(1, Ordering::SeqCst);
                result
            }));
        }
        barrier.wait();

        let reader = deps.open_store().expect("reader store");
        let mut seen = Vec::new();
        while done.load(Ordering::SeqCst) < contenders {
            if let Some(lease) = reader.lease(&session).expect("sample lease") {
                seen.push(lease.token);
            }
            std::thread::yield_now();
        }

        let mut winners = Vec::new();
        let mut conflicts = 0;
        for thread in threads {
            match thread.join().expect("contender thread") {
                Ok(guard) => winners.push(guard),
                Err(CoreError::Store(StoreError::Conflict(_))) => conflicts += 1,
                Err(other) => panic!("round {round}: unexpected acquire error: {other:?}"),
            }
        }
        assert_eq!(winners.len(), 1, "round {round}: exactly one surface wins");
        assert_eq!(conflicts, contenders - 1, "round {round}: every loser is refused");

        let winner = winners.pop().expect("winner");
        assert!(
            seen.iter().all(|token| token == &hash_lease_token(winner.token())),
            "round {round}: a losing acquire exposed its token: {seen:?}"
        );
        assert_eq!(
            token_of(&store, &session),
            hash_lease_token(winner.token()),
            "round {round}: the winner keeps the row"
        );
        winner.release().expect("release winner");
    }
}

#[test]
fn detach_hands_over_the_token_without_releasing() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");

    let target = surface(SurfaceKind::Chat, "laptop", ts());
    let guard = acquire(&deps, &store, &session, &target).expect("lease");
    let token = guard.token().to_owned();
    let detached = guard.detach();

    assert_eq!(detached, token);
    let lease = store.lease(&session).expect("lease").expect("detach keeps the row");
    assert_eq!(lease.token, hash_lease_token(&detached));
    assert_ne!(lease.token, detached, "the row never stores the plaintext");
    assert!(
        store.release_lease(&session, &detached).expect("release detached"),
        "the caller can release the token it owns"
    );
    assert!(store.lease(&session).expect("lease").is_none());
}

#[test]
fn takeover_notice_is_the_exact_spec_text() {
    let at = Timestamp::parse("2026-11-08T14:05:00Z").expect("timestamp");
    assert_eq!(
        stackspirit_core::surface::takeover::notice("phone", at, 0),
        "Taken over by phone at 14:05. This surface is now read-only (follow mode)."
    );
}

/// Creates a session with an explicit role and no job.
fn create_with_role(service: &SessionService, tmp: &TempDir, role: SessionRole) -> SessionId {
    service
        .create_session(NewSession {
            project: None,
            job_id: None,
            role,
            title: "ownership".to_owned(),
            cwd: tmp.path().join("project"),
            parent: None,
            executor: None,
        })
        .expect("create session")
}

fn note_texts(deps: &Deps, session: &SessionId) -> Vec<String> {
    read_events(deps, session)
        .iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect()
}

#[test]
fn desktop_ui_takeover_invalidates_the_previous_token_immediately() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::Orchestrator);
    let store = deps.open_store().expect("store");
    let host = surface(SurfaceKind::Opencode, "main", ts());
    let guard = acquire(&deps, &store, &session, &host).expect("host lease");
    let host_token = guard.token().to_owned();
    assert!(check_lease_with(&store, &session, Some(&host_token)).is_ok());

    let ui = surface(SurfaceKind::DesktopUi, "StackSpirit", clock.now());
    stackspirit_core::takeover(&deps, &store, &session, &ui, clock.now()).expect("takeover");
    let error = check_lease_with(&store, &session, Some(&host_token)).expect_err("old token is dead");
    assert!(matches!(error, CoreError::Refused(text) if text.contains("StackSpirit")));
    let owner = store.session_owner(&session, clock.now()).expect("owner").expect("row");
    assert_eq!(owner.kind, SurfaceKind::DesktopUi);
    assert_eq!(owner.epoch, 2, "acquire was epoch 1, the takeover epoch 2");
    std::mem::forget(guard);
}

#[test]
fn read_only_surface_refuses_a_turn_and_an_ingest_line() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::User);
    let store = deps.open_store().expect("store");
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");
    let old_token = guard.token().to_owned();
    stackspirit_core::takeover(
        &deps,
        &store,
        &session,
        &surface(SurfaceKind::DesktopUi, "ui", ts()),
        ts(),
    )
    .expect("takeover");

    let turn = stackspirit_core::session::remote::begin_turn(
        &deps,
        &store,
        &stackspirit_core::session::remote::BeginTurn {
            session: session.clone(),
            lease: old_token.clone(),
            executor: stackspirit_protocol::ExecutorRef {
                executor: opencode(),
                node: None,
            },
            purpose: RunPurpose::Continue,
            node: local(),
            cwd: None,
            prompt: "hello".to_owned(),
        },
    );
    assert!(
        matches!(turn, Err(CoreError::Refused(_))),
        "a read-only surface cannot start a turn"
    );

    let before = read_events(&deps, &session).len();
    let ack = revocation_ack_for(&store, &session, &old_token, 0)
        .expect("ack")
        .expect("revoked");
    assert!(
        matches!(ack, IngestAck::LeaseRevoked { .. }),
        "an ingest line gets the stop notice"
    );
    assert_eq!(read_events(&deps, &session).len(), before, "nothing was appended");
    std::mem::forget(guard);
}

#[test]
fn user_or_orchestrator_session_without_an_owner_refuses_a_write() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let store = deps.open_store().expect("store");
    for role in [SessionRole::User, SessionRole::Orchestrator] {
        let session = create_with_role(&service, &tmp, role);
        let error = check_lease_with(&store, &session, Some("any-token")).expect_err("no owner");
        assert!(
            matches!(&error, CoreError::Refused(text) if text.contains("no owner")),
            "{role:?}: {error:?}"
        );
        assert!(check_lease_with(&store, &session, None).is_err());
    }
}

#[test]
fn planner_and_keeper_sessions_without_an_owner_still_run_on_the_home() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let store = deps.open_store().expect("store");
    for role in [
        SessionRole::Planner,
        SessionRole::Keeper,
        SessionRole::Worker,
        SessionRole::Verifier,
    ] {
        let session = create_with_role(&service, &tmp, role);
        assert!(
            check_lease_with(&store, &session, None).is_ok(),
            "{role:?} passes with no owner"
        );
    }
}

#[test]
fn stale_interactive_owner_is_refused_before_the_sweep() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::User);
    let store = deps.open_store().expect("store");
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");
    let token = guard.token().to_owned();
    // The heartbeat thread is real-time; the fake clock moves past the stale window without a sweep.
    clock.advance(STALE_AFTER + Duration::from_secs(1));
    let error = check_lease_with(&store, &session, Some(&token)).expect_err("stale owner");
    assert!(
        matches!(&error, CoreError::Refused(text) if text.contains("stale")),
        "{error:?}"
    );
    assert!(
        store.lease(&session).expect("lease").is_some(),
        "the row is still there: no sweep ran"
    );
    let owner = store.session_owner(&session, clock.now()).expect("owner").expect("row");
    assert_eq!(owner.state, stackspirit_protocol::OwnershipState::Stale);
    std::mem::forget(guard);
}

#[test]
fn takeover_writes_one_note_with_the_new_epoch() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::User);
    let store = deps.open_store().expect("store");
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");
    let before = note_texts(&deps, &session)
        .iter()
        .filter(|text| text.contains("taken over"))
        .count();
    stackspirit_core::takeover(
        &deps,
        &store,
        &session,
        &surface(SurfaceKind::DesktopUi, "StackSpirit", ts()),
        ts(),
    )
    .expect("takeover");
    let notes: Vec<String> = note_texts(&deps, &session)
        .into_iter()
        .filter(|text| text.contains("taken over"))
        .collect();
    assert_eq!(notes.len(), before + 1, "exactly one takeover note: {notes:?}");
    let note = notes.last().expect("note");
    assert!(note.contains("owner epoch 2"), "the note names the new epoch: {note}");
    assert!(note.contains("StackSpirit"), "the note names the new owner: {note}");
    assert!(note.contains("from laptop"), "the note names the old holder: {note}");
    assert!(
        note.contains("mode interactive"),
        "the note names the ownership mode: {note}"
    );
    std::mem::forget(guard);
}

#[test]
fn released_interactive_session_has_no_owner_and_refuses_a_write() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::Orchestrator);
    let store = deps.open_store().expect("store");
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Opencode, "main", ts())).expect("lease");
    let token = guard.token().to_owned();
    assert!(check_lease_with(&store, &session, Some(&token)).is_ok());
    guard.release().expect("release");
    assert!(store.session_owner(&session, ts()).expect("owner").is_none());
    let error = check_lease_with(&store, &session, Some(&token)).expect_err("released");
    assert!(matches!(error, CoreError::Refused(text) if text.contains("no owner")));
}

#[test]
fn takeover_idle_is_one_confirmation_and_running_requires_extra_confirmation() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::User);
    let store = deps.open_store().expect("store");
    assert_eq!(
        takeover_confirmation(&store, &session, ts()).expect("none"),
        TakeoverConfirmation::NotNeeded
    );
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");
    assert_eq!(
        takeover_confirmation(&store, &session, ts()).expect("idle"),
        TakeoverConfirmation::Single
    );

    store
        .set_session_state(&session, SessionState::Running, None)
        .expect("running");
    assert_eq!(
        takeover_confirmation(&store, &session, ts()).expect("running"),
        TakeoverConfirmation::Extra
    );
    let target = surface(SurfaceKind::DesktopUi, "ui", ts());
    let error = takeover_confirmed(&deps, &store, &session, &target, ts(), false).expect_err("needs extra");
    assert!(
        matches!(&error, CoreError::Refused(text) if text.contains("running a turn")),
        "{error:?}"
    );
    assert_eq!(
        store.session_owner(&session, ts()).expect("owner").expect("row").holder,
        "laptop",
        "a refused takeover changes nothing"
    );
    takeover_confirmed(&deps, &store, &session, &target, ts(), true).expect("confirmed twice");
    assert_eq!(
        store.session_owner(&session, ts()).expect("owner").expect("row").holder,
        "ui"
    );

    // Idle: one confirmation (the call itself) is enough.
    store
        .set_session_state(&session, SessionState::Idle, None)
        .expect("idle");
    let other = surface(SurfaceKind::Chat, "phone", ts());
    takeover_confirmed(&deps, &store, &session, &other, ts(), false).expect("idle takeover");
    std::mem::forget(guard);
}

#[test]
fn takeover_sends_a_stop_notice_to_the_old_surface() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_with_role(&service, &tmp, SessionRole::User);
    let store = deps.open_store().expect("store");
    let guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");
    let old_token = guard.token().to_owned();
    assert!(
        revocation_ack_for(&store, &session, &old_token, 3)
            .expect("ack")
            .is_none()
    );
    let ui = surface(SurfaceKind::DesktopUi, "StackSpirit", ts());
    store.upsert_surface(&ui).expect("surface");
    store.set_surface_label(&ui.id, Some("Desk UI")).expect("label");
    stackspirit_core::takeover(&deps, &store, &session, &ui, ts()).expect("takeover");
    match revocation_ack_for(&store, &session, &old_token, 3).expect("ack") {
        Some(IngestAck::LeaseRevoked {
            reason, by, last_seq, ..
        }) => {
            assert!(reason.starts_with("ownership_conflict:"), "{reason}");
            assert!(reason.contains("Desk UI"), "the notice names the new owner: {reason}");
            assert!(
                reason.contains("mode interactive"),
                "the notice names the mode: {reason}"
            );
            assert!(reason.contains("stop writing"), "{reason}");
            assert_eq!(by, "StackSpirit");
            assert_eq!(last_seq, 3);
        }
        other => panic!("expected a stop notice, got {other:?}"),
    }
    std::mem::forget(guard);
}

#[test]
fn same_surface_reacquire_is_not_a_conflict_and_a_foreign_surface_still_is() {
    use stackspirit_core::surface::lease::{AgentLeaseAcquire, acquire_agent_lease};
    use stackspirit_protocol::LeaseMode;
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let mine = surface(SurfaceKind::Desktop, "desktop", ts());
    let other = surface(SurfaceKind::Chat, "phone", ts());
    store.upsert_surface(&mine).expect("mine");
    store.upsert_surface(&other).expect("other");
    let info = |s: &Surface| store.surface_by_id(&s.id).expect("lookup").expect("row");

    let first = acquire_agent_lease(&store, &session, &info(&mine), LeaseMode::Acquire, clock.now()).expect("first");
    assert!(matches!(first, AgentLeaseAcquire::Granted { .. }));
    let again = acquire_agent_lease(&store, &session, &info(&mine), LeaseMode::Acquire, clock.now()).expect("again");
    assert!(
        matches!(again, AgentLeaseAcquire::Granted { .. }),
        "a surface re-confirming its own lease is granted, not refused"
    );
    let foreign =
        acquire_agent_lease(&store, &session, &info(&other), LeaseMode::Acquire, clock.now()).expect("foreign");
    assert!(
        matches!(foreign, AgentLeaseAcquire::Conflict(_)),
        "another surface never steals without a takeover"
    );
}

#[test]
fn resume_takeover_of_an_idle_owner_is_one_step() {
    use stackspirit_core::surface::takeover::{ActiveTurnGate, active_turn_gate, active_turn_refusal};
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let _guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Chat, "laptop", ts())).expect("lease");

    let gate = active_turn_gate(&store, &session, ts()).expect("gate");
    assert_eq!(gate, ActiveTurnGate::Clear);
    assert!(
        active_turn_refusal(&gate, false).is_none(),
        "no stop_active needed when idle"
    );
    let mcp = surface(SurfaceKind::Mcp, "mcp", ts());
    stackspirit_core::takeover(&deps, &store, &session, &mcp, ts()).expect("takeover");
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "mcp");
}

#[test]
fn resume_takeover_of_a_running_opencode_owner_takes_two_steps_and_drains() {
    use stackspirit_core::surface::takeover::{
        ACTIVE_TURN_REQUIRES_STOP, ActiveTurnGate, active_turn_gate, active_turn_refusal,
    };
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let _guard = acquire(
        &deps,
        &store,
        &session,
        &surface(SurfaceKind::OpencodeDesktop, "opencode", ts()),
    )
    .expect("lease");
    store
        .set_session_state(&session, SessionState::Running, Some(&opencode()))
        .expect("running");

    let gate = active_turn_gate(&store, &session, ts()).expect("gate");
    assert!(matches!(gate, ActiveTurnGate::Stoppable { .. }), "{gate:?}");
    // Step one: refused without stop_active, nothing changes.
    let (code, _) = active_turn_refusal(&gate, false).expect("refused");
    assert_eq!(code, ACTIVE_TURN_REQUIRES_STOP);
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "opencode");
    // Step two: stop_active passes the gate and the takeover drains the running turn.
    assert!(active_turn_refusal(&gate, true).is_none());
    let mcp = surface(SurfaceKind::Mcp, "mcp", ts());
    let report = stackspirit_core::takeover(&deps, &store, &session, &mcp, ts()).expect("takeover");
    assert!(
        report.drained,
        "the running turn was drained/interrupted before the acquire returned"
    );
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "mcp");
}

/// Inserts an open run for `session` whose process is a fresh `sleep` in its own process group.
fn open_run_with_child(store: &Store, session: &SessionId) -> (std::process::Child, stackspirit_protocol::RunId) {
    use std::os::unix::process::CommandExt;
    let child = std::process::Command::new("sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .expect("spawn sleep");
    let run_id = stackspirit_protocol::RunId::new();
    store
        .insert_run(&stackspirit_protocol::Run {
            id: run_id.clone(),
            job_id: None,
            session_id: Some(session.clone()),
            role: stackspirit_protocol::RunRole::Worker,
            purpose: stackspirit_protocol::RunPurpose::Continue,
            profile: None,
            rung: 0,
            executor: Some(opencode()),
            provider: None,
            node: stackspirit_protocol::NodeName::parse("local").expect("node"),
            native_session_id: None,
            pid: Some(child.id()),
            window: None,
            cwd: None,
            started_at: ts(),
            ended_at: None,
            exit_code: None,
            outcome: None,
            limit_kind: None,
            cost: stackspirit_protocol::Cost::unknown(),
            detail: String::new(),
        })
        .expect("run");
    (child, run_id)
}

#[test]
fn stop_active_turn_aborts_the_run_and_waits_before_the_lease_moves() {
    use stackspirit_core::surface::takeover::{TAKEOVER_STOP_TIMEOUT, stop_active_turn};
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let _guard = acquire(
        &deps,
        &store,
        &session,
        &surface(SurfaceKind::OpencodeDesktop, "opencode", ts()),
    )
    .expect("lease");
    store
        .set_session_state(&session, SessionState::Running, Some(&opencode()))
        .expect("running");
    let (mut child, run_id) = open_run_with_child(&store, &session);

    // The "runner": once the abort signal kills the process it finishes the run and idles the session.
    let runner_deps = deps.clone();
    let runner_session = session.clone();
    let runner = std::thread::spawn(move || {
        let status = child.wait().expect("child exits once aborted");
        let store = runner_deps.open_store().expect("store");
        std::thread::sleep(Duration::from_millis(200));
        store
            .finish_run(
                &run_id,
                &stackspirit_store::RunFinish {
                    outcome: stackspirit_protocol::RunOutcome::Killed,
                    exit_code: None,
                    limit_kind: None,
                    cost: stackspirit_protocol::Cost::unknown(),
                    native_session_id: None,
                    detail: String::new(),
                },
            )
            .expect("finish");
        store
            .set_session_state(&runner_session, SessionState::Idle, None)
            .expect("idle");
        status
    });

    let stopped = stop_active_turn(&store, &session, TAKEOVER_STOP_TIMEOUT).expect("stop");
    assert!(stopped, "the turn stopped within the bound");
    // The abort happened (the process was signalled) and the wait saw the session leave Running ...
    let status = runner.join().expect("runner");
    assert!(!status.success(), "the child was aborted by a signal: {status:?}");
    assert_ne!(
        store.require_session(&session).expect("row").state,
        SessionState::Running
    );
    // ... while the lease had not moved yet: it is only acquired after the stop returned.
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "opencode");
    let mcp = surface(SurfaceKind::Mcp, "mcp", ts());
    stackspirit_core::takeover(&deps, &store, &session, &mcp, ts()).expect("takeover");
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "mcp");
}

#[test]
fn stop_active_turn_reports_a_turn_that_does_not_stop() {
    use stackspirit_core::surface::takeover::stop_active_turn;
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, Some(opencode()));
    let store = deps.open_store().expect("store");
    let _guard = acquire(
        &deps,
        &store,
        &session,
        &surface(SurfaceKind::OpencodeDesktop, "opencode", ts()),
    )
    .expect("lease");
    // Running with no run row to signal: nothing can stop it, so the wait times out.
    store
        .set_session_state(&session, SessionState::Running, Some(&opencode()))
        .expect("running");
    let stopped = stop_active_turn(&store, &session, Duration::from_millis(300)).expect("stop");
    assert!(
        !stopped,
        "a turn that never leaves Running is reported, not assumed stopped"
    );
    assert_eq!(store.lease(&session).expect("lease").expect("held").holder, "opencode");
}

#[test]
fn resume_takeover_of_a_running_external_surface_is_not_stoppable() {
    use stackspirit_core::surface::takeover::{ACTIVE_TURN_NOT_STOPPABLE, active_turn_gate, active_turn_refusal};
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let _guard = acquire(&deps, &store, &session, &surface(SurfaceKind::Mcp, "antigravity", ts())).expect("lease");
    store
        .set_session_state(&session, SessionState::Running, None)
        .expect("running");
    let gate = active_turn_gate(&store, &session, ts()).expect("gate");
    for stop_active in [false, true] {
        let (code, _) = active_turn_refusal(&gate, stop_active).expect("always refused");
        assert_eq!(code, ACTIVE_TURN_NOT_STOPPABLE);
    }
    assert_eq!(
        store.lease(&session).expect("lease").expect("held").holder,
        "antigravity"
    );
}

#[test]
fn resume_context_payload_is_bounded() {
    use stackspirit_core::session::bridge::session_context;
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp, None);
    let store = deps.open_store().expect("store");
    let context = session_context(&deps, &store, &session, Some(3)).expect("context");
    assert!(context["turns"].as_array().map_or(0, Vec::len) <= 3);
    assert!(context.to_string().len() <= 96 * 1024);
}
