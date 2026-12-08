//! Rapid multi-surface takeovers: capsules never carry ownership-transfer boilerplate into
//! `open_items`/seeds, and `session_context` reports capsule staleness explicitly.

mod support;

use std::sync::Arc;

use stackspirit_core::session::bridge::{AppendKind, AppendRequest, session_append, session_context};
use stackspirit_core::session::capsule::{is_transfer_noise, scrub_transfer_noise};
use stackspirit_core::session::seed::seed_prompt;
use stackspirit_core::session::service::SessionService;
use stackspirit_core::{AdapterRegistry, Deps, FixedRng, SystemRunner};
use stackspirit_protocol::{
    Capsule, CapsuleId, CapsuleState, CapsuleTelemetry, CapsuleTrigger, ExecutorRef, NewSession, NodeName, SessionId,
    SessionRole, StackspiritConfig, Timestamp,
};
use stackspirit_store::NodePaths;
use support::fake_git::FakeGit;
use tempfile::TempDir;

const NOISE: [&str; 5] = [
    "ownership_conflict: stop writing, defer to new owner",
    "Capsule pending for the incoming surface",
    "No further work can proceed in this executor",
    "Stop writing to this session",
    "Defer to new owner antigravity",
];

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
            title: "Takeover test".to_owned(),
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

/// Inserts a capsule row as a switch writer would, with the ownership boilerplate a dying
/// executor tends to leave behind.
fn noisy_capsule(deps: &Deps, session: &SessionId, at_seq: u64, minute: u32) -> Capsule {
    let capsule = Capsule {
        version: stackspirit_protocol::CAPSULE_VERSION,
        capsule_id: CapsuleId::new(),
        session_id: session.clone(),
        created_at: Timestamp::parse(&format!("2026-11-18T19:{minute:02}:00Z")).expect("ts"),
        at_seq,
        trigger: CapsuleTrigger::Switch,
        from: ExecutorRef {
            executor: stackspirit_protocol::Executor::parse("claude-code:opus").expect("executor"),
            node: None,
        },
        intent: "Ship the feature".to_owned(),
        constraints: vec![],
        decisions: vec![],
        state: CapsuleState {
            done: vec!["wrote parser".to_owned()],
            in_progress: vec![NOISE[0].to_owned()],
            blocked: vec![
                NOISE[0].to_owned(),
                "waiting on API key from user".to_owned(),
                NOISE[2].to_owned(),
            ],
            next_steps: vec![
                NOISE[1].to_owned(),
                "add tests".to_owned(),
                NOISE[3].to_owned(),
                NOISE[4].to_owned(),
            ],
        },
        files: vec![],
        gotchas: vec![],
        open_questions: vec![NOISE[3].to_owned(), "which port?".to_owned()],
        telemetry: CapsuleTelemetry {
            turns: 1,
            tokens_in: 0,
            tokens_out: 0,
            usd: None,
        },
    };
    let store = deps.open_store().expect("store");
    store.insert_capsule(&capsule, "capsule.json").expect("insert");
    capsule
}

fn items(context: &serde_json::Value) -> Vec<String> {
    context["open_items"]
        .as_array()
        .expect("open_items")
        .iter()
        .map(|item| item.as_str().expect("str").to_owned())
        .collect()
}

#[test]
fn noise_filter_matches_boilerplate_and_keeps_real_work() {
    for text in NOISE {
        assert!(is_transfer_noise(text), "{text}");
    }
    assert!(!is_transfer_noise("add tests for the parser"));
}

#[test]
fn rapid_takeovers_never_leak_ownership_noise_and_signal_staleness() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    // stackspirit -> antigravity -> stackspirit -> antigravity
    for (round, surface) in ["antigravity", "stackspirit", "antigravity"].iter().enumerate() {
        append(
            &deps,
            &session,
            &format!("work before handing to {surface}"),
            &format!("k-{round}"),
        );
        let store = deps.open_store().expect("store");
        let before = session_context(&deps, &store, &session, None).expect("context");
        let tail = before["tail_seq"].as_u64().expect("tail_seq");
        let capsule = noisy_capsule(&deps, &session, tail, round as u32 + 1);
        let context = session_context(&deps, &store, &session, None).expect("context");
        let listed = items(&context).join("\n");
        for marker in [
            "ownership_conflict",
            "stop writing",
            "defer to new owner",
            "capsule pending",
            "No further work",
        ] {
            assert!(
                !listed.to_lowercase().contains(&marker.to_lowercase()),
                "round {round}: {listed}"
            );
        }
        assert!(listed.contains("waiting on API key from user"), "{listed}");
        assert!(listed.contains("add tests"), "{listed}");
        assert!(listed.contains("which port?"), "{listed}");
        assert_eq!(context["capsule_at_seq"], capsule.at_seq);
        assert_eq!(context["capsule_stale"], false, "capsule covers the tail: {context}");

        let mut seeded = capsule.clone();
        scrub_transfer_noise(&mut seeded);
        let seed = seed_prompt(&capsule, &[], 0, "continue").to_lowercase();
        assert!(
            !seed.contains("ownership_conflict") && !seed.contains("stop writing"),
            "{seed}"
        );
        assert!(seed.contains("add tests"));
    }
    // A takeover lands a new message after the capsule: the capsule is now stale.
    append(&deps, &session, "fresh message after the switch capsule", "k-late");
    let store = deps.open_store().expect("store");
    let stale = session_context(&deps, &store, &session, None).expect("context");
    assert_eq!(stale["capsule_stale"], true, "{stale}");
    assert!(stale["tail_seq"].as_u64().unwrap() > stale["capsule_at_seq"].as_u64().unwrap());
}

#[test]
fn a_session_without_a_capsule_is_reported_stale() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    append(&deps, &session, "hello", "k-1");
    let store = deps.open_store().expect("store");
    let context = session_context(&deps, &store, &session, None).expect("context");
    assert!(context["capsule_at_seq"].is_null());
    assert_eq!(context["capsule_stale"], true);
}
