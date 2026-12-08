//! Rolling Universal Session compaction: older turns fold into one cumulative `compact`
//! capsule, the recent tail and the raw log stay, secrets never reach the capsule or the
//! `PreCompact` payload.

mod support;

use std::sync::{Arc, Mutex};

use stackspirit_core::session::bridge::{AppendKind, AppendRequest, session_append, session_context};
use stackspirit_core::session::compaction::{
    CompactOutcome, DEFAULT_KEEP_TURNS, PreCompactEvent, PreCompactHook, compact_session_rolling, resolve_keep_turns,
};
use stackspirit_core::session::service::SessionService;
use stackspirit_core::{AdapterRegistry, CoreError, Deps, FixedRng, SystemRunner};
use stackspirit_protocol::{
    CapsuleTrigger, NewSession, NodeName, SessionId, SessionRole, StackspiritConfig, Timestamp,
};
use stackspirit_store::NodePaths;
use stackspirit_store::session_log::SessionLog;
use support::fake_git::FakeGit;
use tempfile::TempDir;

fn deps(tmp: &TempDir) -> Deps {
    let paths = NodePaths::new(tmp.path().join("node"));
    paths.ensure().expect("node paths");
    let mut config = StackspiritConfig::with_defaults_for_tests();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).expect("project dir");
    config.project.path = Some(project.to_string_lossy().into_owned());
    Deps {
        paths,
        config: Arc::new(config),
        node: NodeName::parse("home-1").expect("node"),
        clock: Arc::new(stackspirit_protocol::FakeClock::at(
            Timestamp::parse("2026-11-18T18:00:00Z").expect("ts"),
        )),
        log: Arc::new(stackspirit_protocol::MemoryLog::new()),
        adapters: Arc::new(AdapterRegistry::new()),
        windows: Arc::new(stackspirit_tmux::fake::FakeWindows::new()),
        git: Arc::new(FakeGit::new()),
        cmd: Arc::new(SystemRunner),
        rng: Arc::new(FixedRng(0)),
    }
}

fn new_session(deps: &Deps) -> SessionId {
    SessionService::new(deps.clone())
        .create_session(NewSession {
            project: None,
            job_id: None,
            role: SessionRole::User,
            title: "Compact test".to_owned(),
            cwd: deps.paths.root().join("..").join("project"),
            parent: None,
            executor: None,
        })
        .expect("session")
}

fn append(deps: &Deps, session: &SessionId, text: &str, key: &str) {
    let store = deps.open_store().expect("store");
    session_append(
        deps,
        &store,
        &AppendRequest {
            session: session.clone(),
            kind: AppendKind::User,
            text: text.to_owned(),
            idempotency_key: key.to_owned(),
            actor: "session:test/surface:test".to_owned(),
            origin: "test".to_owned(),
        },
    )
    .expect("append");
}

fn append_n(deps: &Deps, session: &SessionId, from: usize, to: usize) {
    for index in from..to {
        append(deps, session, &format!("turn number {index}"), &format!("k-{index}"));
    }
}

fn compact(deps: &Deps, session: &SessionId, keep: usize) -> CompactOutcome {
    let store = deps.open_store().expect("store");
    compact_session_rolling(deps, &store, session, keep, None).expect("compact")
}

fn log_len(deps: &Deps, session: &SessionId) -> usize {
    SessionLog::open_read(&deps.paths, session)
        .expect("log")
        .read_all()
        .expect("events")
        .len()
}

#[test]
fn keep_turns_defaults_and_is_bounded() {
    assert_eq!(resolve_keep_turns(None).expect("default"), DEFAULT_KEEP_TURNS);
    assert_eq!(DEFAULT_KEEP_TURNS, 12);
    assert_eq!(resolve_keep_turns(Some(0)).expect("zero"), 0);
    assert!(resolve_keep_turns(Some(1_000_000)).is_err());
}

#[test]
fn compact_folds_older_turns_and_keeps_the_log() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 20);
    let before = log_len(&deps, &session);

    let outcome = compact(&deps, &session, 5);
    assert!(!outcome.noop);
    assert_eq!(outcome.folded_turns, 15);
    assert_eq!(outcome.kept_turns, 5);
    assert!(outcome.compacted_at.is_some());

    let store = deps.open_store().expect("store");
    let row = store.require_session(&session).expect("row");
    assert_eq!(row.last_capsule_id, outcome.capsule_id);
    assert!(store.lifecycle_compacted_at(&session).expect("compacted_at").is_some());
    let capsule = store.latest_capsule(&session).expect("capsule").expect("some");
    assert_eq!(capsule.trigger, CapsuleTrigger::Compact);
    assert!(capsule.state.done.iter().any(|line| line.contains("turn number 0")));
    assert!(capsule.state.done.iter().any(|line| line.contains("turn number 14")));
    assert!(
        !capsule.state.done.iter().any(|line| line.contains("turn number 15")),
        "the kept tail is not folded"
    );
    // The raw log stays: only the capsule event was appended.
    assert_eq!(log_len(&deps, &session), before + 1);
    assert!(deps.paths.log_path(&session).is_file());
}

#[test]
fn nothing_to_fold_is_a_noop() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 4);
    let outcome = compact(&deps, &session, 12);
    assert!(outcome.noop);
    assert!(outcome.capsule_id.is_none());
    let store = deps.open_store().expect("store");
    assert!(store.lifecycle_compacted_at(&session).expect("compacted_at").is_none());
    assert!(store.latest_capsule(&session).expect("capsule").is_none());
}

#[test]
fn second_compaction_replaces_the_rolling_capsule() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 10);
    let first = compact(&deps, &session, 3);
    append_n(&deps, &session, 10, 20);
    let second = compact(&deps, &session, 3);

    assert!(!second.noop);
    assert_eq!(second.superseded_capsule_id, first.capsule_id);
    assert_ne!(second.capsule_id, first.capsule_id);
    assert_eq!(second.folded_turns, 10, "only the turns not already folded");
    assert_eq!(second.total_folded_turns, 17);

    let store = deps.open_store().expect("store");
    let compacts: Vec<_> = store
        .list_capsules(&session)
        .expect("capsules")
        .into_iter()
        .filter(|capsule| capsule.trigger == CapsuleTrigger::Compact)
        .collect();
    assert_eq!(compacts.len(), 2, "history keeps the superseded row");
    let latest = store.latest_capsule(&session).expect("latest").expect("some");
    assert_eq!(Some(latest.capsule_id.clone()), second.capsule_id);
    // One cumulative summary: it carries the first fold's lines and the new ones once each.
    let count = |needle: &str| latest.state.done.iter().filter(|line| line.contains(needle)).count();
    assert_eq!(count("turn number 0"), 1);
    assert_eq!(count("turn number 6"), 1);
    assert_eq!(count("turn number 16"), 1);
    assert_eq!(
        latest
            .gotchas
            .iter()
            .filter(|g| g.starts_with("Rolling compaction:"))
            .count(),
        1
    );

    // Compacting again with nothing new is a no-op that points at the existing capsule.
    let again = compact(&deps, &session, 3);
    assert!(again.noop);
    assert_eq!(again.capsule_id, second.capsule_id);
}

#[test]
fn compaction_redacts_secrets_in_the_capsule_and_the_hook_payload() {
    struct Capture(Mutex<Vec<PreCompactEvent>>);
    impl PreCompactHook for Capture {
        fn pre_compact(&self, event: &PreCompactEvent) -> Result<(), CoreError> {
            self.0.lock().expect("lock").push(event.clone());
            Ok(())
        }
    }
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    let secret = format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000");
    append(&deps, &session, &format!("my key is {secret}"), "k-secret");
    append_n(&deps, &session, 0, 6);

    let store = deps.open_store().expect("store");
    let hook = Capture(Mutex::new(Vec::new()));
    let outcome = compact_session_rolling(&deps, &store, &session, 2, Some(&hook)).expect("compact");
    assert!(!outcome.noop);

    let events = hook.0.lock().expect("lock");
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.session, session);
    assert_eq!(event.turns.len(), outcome.folded_turns);
    assert_eq!(event.keep_turns, 2);
    assert!(event.previous_capsule.is_none());
    assert!(event.folded_through_seq >= event.folded_from_seq);
    let payload = serde_json::to_string(event).expect("payload json");
    assert!(!payload.contains(&secret), "hook payload leaked: {payload}");
    let capsule = store.latest_capsule(&session).expect("capsule").expect("some");
    let body = serde_json::to_string(&capsule).expect("capsule json");
    assert!(!body.contains(&secret), "capsule leaked: {body}");
    assert!(body.contains("[redacted]"), "{body}");
    let file = std::fs::read_to_string(
        stackspirit_store::session_files::list_capsule_files(&deps.paths, &session)
            .expect("files")
            .into_iter()
            .last()
            .expect("capsule file"),
    )
    .expect("read file");
    assert!(!file.contains(&secret), "capsule file leaked");
}

#[test]
fn a_failing_hook_aborts_compaction_without_writing() {
    struct Fail;
    impl PreCompactHook for Fail {
        fn pre_compact(&self, _event: &PreCompactEvent) -> Result<(), CoreError> {
            Err(CoreError::Invalid("retain failed".to_owned()))
        }
    }
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 8);
    let store = deps.open_store().expect("store");
    assert!(compact_session_rolling(&deps, &store, &session, 2, Some(&Fail)).is_err());
    assert!(store.latest_capsule(&session).expect("capsule").is_none());
    assert!(store.lifecycle_compacted_at(&session).expect("compacted_at").is_none());
}

#[test]
fn session_context_returns_the_rolling_summary_and_recent_tail() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 15);
    compact(&deps, &session, 4);
    let store = deps.open_store().expect("store");
    let context = session_context(&deps, &store, &session, Some(4)).expect("context");
    assert_eq!(context["summary_of_earlier"]["source"], "capsule");
    assert_eq!(context["turns_returned"], 4);
    let text = context["turns"].to_string();
    assert!(text.contains("turn number 14"), "{text}");
    assert!(!text.contains("turn number 3\""), "{text}");
}

#[test]
fn session_context_includes_telemetry_and_compaction_updates_it() {
    use stackspirit_core::session::context_telemetry::{TelemetryUpdate, read_telemetry, write_telemetry};
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append_n(&deps, &session, 0, 15);
    let store = deps.open_store().expect("store");
    // No record yet: the field is present and null.
    let context = session_context(&deps, &store, &session, Some(4)).expect("context");
    assert!(context.as_object().expect("object").contains_key("telemetry"));
    assert!(context["telemetry"].is_null());
    // A pushed live reading is returned.
    let now = stackspirit_protocol::Timestamp::parse("2026-12-06T12:00:00Z").expect("ts");
    write_telemetry(
        &store,
        &session,
        &TelemetryUpdate {
            context_used: Some(90_000),
            context_limit: Some(200_000),
            ..TelemetryUpdate::default()
        },
        now,
    )
    .expect("write");
    let context = session_context(&deps, &store, &session, Some(4)).expect("context");
    assert_eq!(context["telemetry"]["context_used"], 90_000);
    // Compaction resets the stored reading to the capsule estimate.
    compact(&deps, &session, 4);
    let after = read_telemetry(&store, &session).expect("read").expect("record");
    assert!(after.context_used.expect("used") < 90_000, "{after:?}");
    let context = session_context(&deps, &store, &session, Some(4)).expect("context");
    assert_eq!(context["telemetry"]["context_used"], after.context_used.expect("used"));
}
