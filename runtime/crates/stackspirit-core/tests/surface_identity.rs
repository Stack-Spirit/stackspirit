//! Surface identity: Take over records a StackSpirit Desktop surface, OpenCode surfaces are
//! qualified, the migration rewrites legacy rows idempotently, and `session_context` reports
//! the qualified owner. Hermetic: a temporary home and a fake clock.
#![allow(unused_imports, dead_code)]

mod support;

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use stackspirit_core::session::service::SessionService;
use stackspirit_core::surface::lease::{
    AcquireLease, HEARTBEAT_INTERVAL, LeaseGuard, STALE_AFTER, TakeoverConfirmation, check_lease_with,
    revocation_ack_for, takeover_confirmation,
};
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

use stackspirit_core::session::bridge::session_context;
use stackspirit_core::surface::identity::migrate_surface_identity;

fn orchestrator_session(deps: &Deps, tmp: &TempDir) -> SessionId {
    let service = SessionService::new(deps.clone());
    service
        .create_session(NewSession {
            project: None,
            job_id: None,
            role: SessionRole::Orchestrator,
            title: "identity".to_owned(),
            cwd: tmp.path().join("project"),
            parent: None,
            executor: None,
        })
        .expect("session")
}

fn legacy_surface(app: Option<&str>, holder: &str, metadata: serde_json::Value) -> Surface {
    let mut surface = surface(SurfaceKind::Opencode, holder, ts());
    surface.app = app.map(str::to_owned);
    surface.metadata = metadata;
    surface
}

#[test]
fn take_over_records_a_desktop_surface_and_release_makes_the_session_available() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let session = orchestrator_session(&deps, &tmp);
    let store = deps.open_store().expect("store");
    let host = surface(SurfaceKind::OpencodeDesktop, "macbook", ts());
    let guard = acquire(&deps, &store, &session, &host).expect("host lease");
    let before = store.session_owner(&session, ts()).unwrap().unwrap();
    assert_eq!(before.kind, SurfaceKind::OpencodeDesktop);
    assert_eq!(before.label.as_deref(), Some("OpenCode Desktop · local"));

    let ui = surface(SurfaceKind::Desktop, "stackspirit", clock.now());
    stackspirit_core::takeover(&deps, &store, &session, &ui, clock.now()).expect("takeover");
    let after = store.session_owner(&session, clock.now()).unwrap().unwrap();
    assert_eq!(after.kind, SurfaceKind::Desktop);
    assert_eq!(after.label.as_deref(), Some("StackSpirit Desktop · local"));
    assert_eq!(after.epoch, before.epoch + 1);
    assert_eq!(after.session_id, session);
    assert_eq!(
        store.lease(&session).unwrap().unwrap().surface_kind,
        SurfaceKind::Desktop
    );
    // The OpenCode surface row and its label survive the takeover.
    assert_eq!(
        store.surface_label(&host.id).unwrap().as_deref(),
        Some("OpenCode Desktop · local")
    );
    std::mem::forget(guard);

    let token = token_of(&store, &session);
    assert!(store.release_lease_hash(&session, &token).unwrap());
    assert!(store.session_owner(&session, clock.now()).unwrap().is_none());
}

#[test]
fn legacy_opencode_label_and_unknown_kinds_still_render() {
    let legacy = SurfaceKind::parse_name("opencode").expect("legacy kind");
    assert_eq!(legacy.display_name(), "OpenCode");
    assert_eq!(SurfaceKind::parse_name("opencode_cli"), Some(SurfaceKind::OpencodeCli));
    assert_eq!(SurfaceKind::OpencodeWeb.display_name(), "OpenCode Web");
    assert_eq!(SurfaceKind::Desktop.store_name(), "desktop");
    assert_eq!(SurfaceKind::parse_name("future-kind"), None);
}

#[test]
fn pairing_apps_map_to_three_distinct_opencode_kinds() {
    assert_eq!(
        SurfaceKind::from_app("opencode-desktop"),
        Some(SurfaceKind::OpencodeDesktop)
    );
    assert_eq!(SurfaceKind::from_app("opencode-cli"), Some(SurfaceKind::OpencodeCli));
    assert_eq!(SurfaceKind::from_app("opencode-web"), Some(SurfaceKind::OpencodeWeb));
    assert_eq!(SurfaceKind::from_app("opencode"), None);
    assert_eq!(SurfaceKind::from_app("claude-code"), None);
}

#[test]
fn migration_qualifies_each_provenance_leaves_ambiguous_rows_and_is_idempotent() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let store = deps.open_store().expect("store");

    let specs: Vec<(Surface, SurfaceKind)> = vec![
        (
            legacy_surface(Some("opencode-desktop"), "mac", serde_json::json!({})),
            SurfaceKind::OpencodeDesktop,
        ),
        (
            legacy_surface(None, "mac", serde_json::json!({"mode": "opencode-cli"})),
            SurfaceKind::OpencodeCli,
        ),
        (
            legacy_surface(None, "OpenCode Web on mac", serde_json::json!({})),
            SurfaceKind::OpencodeWeb,
        ),
        (
            legacy_surface(None, "mac", serde_json::json!({})),
            SurfaceKind::Opencode,
        ),
    ];
    let mut sessions = Vec::new();
    let mut guards = Vec::new();
    for (surface, _) in &specs {
        let session = orchestrator_session(&deps, &tmp);
        guards.push(acquire(&deps, &store, &session, surface).expect("lease"));
        sessions.push(session);
    }

    let first = migrate_surface_identity(&deps, &store, &[], false).expect("migrate");
    assert!(!first.noop);
    assert_eq!(first.rewritten.len(), 3);
    assert_eq!(first.legacy.len(), 1);
    let backup = first.backup.clone().expect("backup path");
    assert!(backup.is_file(), "backup written before the first write");
    for ((surface, expected), session) in specs.iter().zip(&sessions) {
        let row = store.surface(&surface.id).unwrap().unwrap();
        assert_eq!(row.kind, *expected);
        let owner = store.session_owner(session, clock.now()).unwrap().unwrap();
        assert_eq!(owner.kind, *expected, "the lease reports the qualified kind");
    }
    let qualified = store.session_owner(&sessions[0], clock.now()).unwrap().unwrap();
    assert_eq!(qualified.label.as_deref(), Some("OpenCode Desktop · local"));
    let notes = notes_of(&deps, &sessions[0]);
    assert!(
        notes.iter().any(|text| text.contains("surface identity migrated")),
        "{notes:?}"
    );
    assert!(notes.iter().all(|text| !text.contains("token")));
    let legacy_notes = notes_of(&deps, &sessions[3]);
    assert!(
        legacy_notes.iter().any(|text| text.contains("opencode-legacy")),
        "{legacy_notes:?}"
    );

    let events_before: usize = sessions.iter().map(|s| read_events(&deps, s).len()).sum();
    let second = migrate_surface_identity(&deps, &store, &[], false).expect("rerun");
    assert!(second.noop, "{second:?}");
    assert!(second.backup.is_none());
    let events_after: usize = sessions.iter().map(|s| read_events(&deps, s).len()).sum();
    assert_eq!(events_before, events_after, "a second run appends nothing");
    for guard in guards {
        std::mem::forget(guard);
    }
}

#[test]
fn migration_override_supplies_owner_evidence_and_rejects_non_opencode_kinds() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let store = deps.open_store().expect("store");
    let surface = legacy_surface(None, "mac", serde_json::json!({}));
    let session = orchestrator_session(&deps, &tmp);
    let guard = acquire(&deps, &store, &session, &surface).expect("lease");

    let error = migrate_surface_identity(&deps, &store, &[(surface.id.clone(), SurfaceKind::Desktop)], false)
        .expect_err("not an OpenCode mode");
    assert!(matches!(error, CoreError::Invalid(_)));
    let dry = migrate_surface_identity(
        &deps,
        &store,
        &[(surface.id.clone(), SurfaceKind::OpencodeDesktop)],
        true,
    )
    .expect("dry run");
    assert_eq!(dry.rewritten.len(), 1);
    assert_eq!(store.surface(&surface.id).unwrap().unwrap().kind, SurfaceKind::Opencode);

    migrate_surface_identity(
        &deps,
        &store,
        &[(surface.id.clone(), SurfaceKind::OpencodeDesktop)],
        false,
    )
    .expect("migrate");
    let owner = store.session_owner(&session, clock.now()).unwrap().unwrap();
    assert_eq!(owner.kind, SurfaceKind::OpencodeDesktop);
    std::mem::forget(guard);
}

#[test]
fn session_context_reports_the_qualified_owner_before_and_after_take_over() {
    let tmp = tempdir().expect("tempdir");
    let clock = FakeClock::at(ts());
    let deps = deps(&tmp, &clock);
    let store = deps.open_store().expect("store");
    let session = orchestrator_session(&deps, &tmp);

    let none = session_context(&deps, &store, &session, None).expect("context");
    assert_eq!(none["owner"]["state"], "available");

    let host = surface(SurfaceKind::OpencodeDesktop, "macbook", ts());
    let guard = acquire(&deps, &store, &session, &host).expect("lease");
    let context = session_context(&deps, &store, &session, None).expect("context");
    assert_eq!(context["owner"]["kind"], "opencode-desktop");
    assert_eq!(context["owner"]["kind_label"], "OpenCode Desktop");
    assert_eq!(context["owner"]["label"], "OpenCode Desktop · local");
    assert_eq!(context["session"]["id"], session.as_str());

    let ui = surface(SurfaceKind::Desktop, "stackspirit", clock.now());
    stackspirit_core::takeover(&deps, &store, &session, &ui, clock.now()).expect("takeover");
    let after = session_context(&deps, &store, &session, None).expect("context");
    assert_eq!(after["owner"]["kind"], "desktop");
    assert_eq!(after["owner"]["label"], "StackSpirit Desktop · local");
    assert_eq!(after["owner"]["epoch"], context["owner"]["epoch"].as_u64().unwrap() + 1);
    assert_eq!(after["session"]["id"], context["session"]["id"]);
    let text = after.to_string();
    assert!(!text.contains("token"));
    std::mem::forget(guard);
}

fn notes_of(deps: &Deps, session: &SessionId) -> Vec<String> {
    read_events(deps, session)
        .iter()
        .filter_map(|event| match event.body() {
            Ok(EventBody::Note(note)) => Some(note.text),
            _ => None,
        })
        .collect()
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
