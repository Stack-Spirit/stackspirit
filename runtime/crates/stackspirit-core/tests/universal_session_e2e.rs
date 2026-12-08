//! Universal Session E2E (Stage 1): VPS surface A -> atomic takeover -> VPS surface B ->
//! takeover back to A on an isolated test project. Verifies epoch fencing of the previous
//! writer and transcript/capsule continuity on the Home DB, with no Mac agent involved.

mod support;

use std::path::Path;
use std::sync::Arc;

use stackspirit_core::session::service::SessionService;
use stackspirit_core::surface::lease::{AcquireLease, LeaseGuard, check_lease_with};
use stackspirit_core::{AdapterRegistry, CoreError, Deps};
use stackspirit_protocol::{
    Actor, AssistantMessage, Clock, EventBody, Executor, FakeClock, HarnessKind, MemoryLog, NewSession, NodeName,
    SessionId, SessionRole, Surface, SurfaceId, SurfaceKind, SwitchReason, SwitchState, Timestamp,
};
use stackspirit_store::session_log::{NewEvent, SessionLog, index_row};
use stackspirit_store::{NodePaths, Store};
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

fn create_session(service: &SessionService, tmp: &TempDir) -> SessionId {
    service
        .create_session(NewSession {
            project: None,
            job_id: None,
            role: SessionRole::Worker,
            title: "universal session e2e".to_owned(),
            cwd: tmp.path().join("project"),
            parent: None,
            executor: Some(opencode()),
        })
        .expect("create session")
}

fn surface(holder: &str, now: Timestamp) -> Surface {
    Surface {
        id: SurfaceId::new(),
        kind: SurfaceKind::Chat,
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

fn events(deps: &Deps, session: &SessionId) -> Vec<stackspirit_protocol::EventEnvelope> {
    SessionLog::open_read(&deps.paths, session)
        .expect("open log")
        .read_all()
        .expect("read log")
}

fn notes(deps: &Deps, session: &SessionId) -> Vec<String> {
    events(deps, session)
        .into_iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect()
}

#[test]
fn vps_surface_a_to_b_and_back_fences_writers_and_keeps_transcript() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let service = SessionService::new(deps.clone());
    let session = create_session(&service, &tmp);
    let store = deps.open_store().expect("store");

    // Surface A (VPS OpenCode) attaches and writes the first transcript line.
    let surface_a = surface("vps-opencode", ts());
    let guard_a = acquire(&deps, &store, &session, &surface_a).expect("A attaches");
    let token_a = guard_a.token().to_owned();
    let epoch_a = store.ownership(&session).expect("ownership").expect("owner").epoch;
    check_lease_with(&store, &session, Some(&token_a)).expect("A may write");
    notes_append(&deps, &session, "A: first line");
    let before = events(&deps, &session).len();

    // Atomic takeover by surface B (VPS Claude CLI).
    let surface_b = surface("vps-claude", clock.now());
    let report = stackspirit_core::takeover(&deps, &store, &session, &surface_b, clock.now()).expect("takeover to B");
    assert_eq!(report.previous.as_deref(), Some("vps-opencode"));
    let capsule_ab = report.capsule_id.expect("capsule written for B");
    let owner_b = store.ownership(&session).expect("ownership").expect("owner");
    assert_eq!(owner_b.lease.holder, "vps-claude");
    assert_eq!(owner_b.epoch, epoch_a + 1, "epoch is bumped by the takeover");
    assert!(
        check_lease_with(&store, &session, Some(&token_a)).is_err(),
        "A is fenced"
    );
    let capsule = store
        .latest_capsule(&session)
        .expect("capsule")
        .expect("latest capsule");
    assert_eq!(capsule.capsule_id, capsule_ab);
    let after_b = events(&deps, &session);
    assert!(after_b.len() > before, "the transcript only grows");
    assert!(
        notes(&deps, &session).iter().any(|n| n == "A: first line"),
        "A's line survives"
    );

    // B writes, then A takes the session back.
    notes_append(&deps, &session, "B: second line");
    let report =
        stackspirit_core::takeover(&deps, &store, &session, &surface_a, clock.now()).expect("takeover back to A");
    assert_eq!(report.previous.as_deref(), Some("vps-claude"));
    let capsule_ba = report.capsule_id.expect("capsule written for A");
    assert_ne!(capsule_ba, capsule_ab, "each handoff writes a fresh capsule");
    let owner_a = store.ownership(&session).expect("ownership").expect("owner");
    assert_eq!(owner_a.lease.holder, "vps-opencode");
    assert_eq!(owner_a.epoch, epoch_a + 2);
    assert!(
        check_lease_with(&store, &session, Some(&token_a)).is_err(),
        "A's old token stays dead"
    );

    let all = notes(&deps, &session);
    let first = all.iter().position(|n| n == "A: first line").expect("A line");
    let second = all.iter().position(|n| n == "B: second line").expect("B line");
    assert!(first < second, "transcript order is preserved");
    assert!(all.iter().any(|n| n.starts_with("taken over by vps-claude")));
    assert!(all.iter().any(|n| n.starts_with("taken over by vps-opencode")));
    let switches = store.list_switches(&session).expect("switches");
    assert_eq!(switches.len(), 2);
    assert!(
        switches
            .iter()
            .all(|s| s.reason == SwitchReason::Takeover && s.state == SwitchState::Completed)
    );
    assert_eq!(
        store
            .latest_capsule(&session)
            .expect("capsule")
            .expect("capsule")
            .capsule_id,
        capsule_ba
    );
}

fn notes_append(deps: &Deps, session: &SessionId, text: &str) {
    let store = deps.open_store().expect("store");
    let log = SessionLog::open(&deps.paths, session, deps.clock.clone()).expect("open log");
    let appended = log
        .append(NewEvent {
            actor: Actor::System,
            source: stackspirit_protocol::EventSource {
                harness: HarnessKind::Stackspirit,
                model: None,
                node: Some(local()),
                native_session_id: None,
            },
            body: EventBody::Note(stackspirit_protocol::Note { text: text.to_owned() }),
            raw: None,
            ts: None,
        })
        .expect("append");
    store.index_event(&index_row(&appended)).expect("index");
    log.sync().expect("sync");
}
