//! The MCP continuity bridge: `session_context` is bounded and secret-free, and
//! `session_append` is idempotent and records actor and origin.

mod support;

use std::sync::Arc;

use stackspirit_core::session::bridge::{
    AppendKind, AppendRequest, CONTEXT_MAX_BYTES, MAX_CONTEXT_TURNS, session_append, session_context,
};
use stackspirit_core::session::service::SessionService;
use stackspirit_core::{AdapterRegistry, Deps, FixedRng, SystemRunner};
use stackspirit_protocol::{NewSession, NodeName, SessionId, SessionRole, StackspiritConfig, Timestamp};
use stackspirit_store::NodePaths;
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
            title: "Bridge test".to_owned(),
            cwd: deps.paths.root().join("..").join("project"),
            parent: None,
            executor: None,
        })
        .expect("session")
}

fn append(deps: &Deps, session: &SessionId, kind: AppendKind, text: &str, key: &str) -> (u64, bool) {
    let store = deps.open_store().expect("store");
    let outcome = session_append(
        deps,
        &store,
        &AppendRequest {
            session: session.clone(),
            kind,
            text: text.to_owned(),
            idempotency_key: key.to_owned(),
            actor: "session:test/surface:claude-desktop".to_owned(),
            origin: "claude-desktop".to_owned(),
        },
    )
    .expect("append");
    (outcome.seq, outcome.duplicate)
}

#[test]
fn append_is_idempotent_and_records_actor_and_origin() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);

    let (seq, duplicate) = append(&deps, &session, AppendKind::User, "hello from desktop", "k-1");
    assert!(!duplicate);
    let (again, duplicate) = append(&deps, &session, AppendKind::User, "hello from desktop", "k-1");
    assert!(duplicate, "a retried key must not write again");
    assert_eq!(again, seq);
    let (other, duplicate) = append(&deps, &session, AppendKind::Assistant, "hi", "k-2");
    assert!(!duplicate);
    assert_eq!(other, seq + 1);

    let reader = stackspirit_store::session_log::SessionLog::open_read(&deps.paths, &session).expect("read");
    let events = reader.read_all().expect("events");
    let bridged: Vec<_> = events.iter().filter(|e| e.raw.is_some()).collect();
    assert_eq!(bridged.len(), 2, "exactly one event per distinct key");
    let raw = bridged[0].raw.as_ref().expect("raw");
    assert_eq!(raw["bridge"]["actor"], "session:test/surface:claude-desktop");
    assert_eq!(raw["bridge"]["origin"], "claude-desktop");
    assert_eq!(raw["bridge"]["idempotency_key"], "k-1");
    // The event is indexed in the same database as the session.
    let store = deps.open_store().expect("store");
    assert!(store.require_session(&session).expect("row").last_seq >= other);
}

#[test]
fn append_rejects_bad_input() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    let store = deps.open_store().expect("store");
    let base = AppendRequest {
        session: session.clone(),
        kind: AppendKind::Note,
        text: "ok".to_owned(),
        idempotency_key: "key".to_owned(),
        actor: "a".to_owned(),
        origin: "o".to_owned(),
    };
    for bad in [
        AppendRequest {
            idempotency_key: String::new(),
            ..base.clone()
        },
        AppendRequest {
            idempotency_key: "has space".to_owned(),
            ..base.clone()
        },
        AppendRequest {
            text: "  ".to_owned(),
            ..base.clone()
        },
        AppendRequest {
            text: "x".repeat(16_001),
            ..base.clone()
        },
        AppendRequest {
            origin: String::new(),
            ..base.clone()
        },
    ] {
        assert!(session_append(&deps, &store, &bad).is_err());
    }
    assert!(AppendKind::parse("system").is_err());
}

#[test]
fn context_is_bounded_secret_free_and_reports_the_tail() {
    let tmp = TempDir::new().expect("tmp");
    let deps = deps(&tmp);
    let session = new_session(&deps);
    let store = deps.open_store().expect("store");
    // Split literal so the secret scan does not flag this test source.
    let token = format!("{}{}", "gh", "p_0123456789abcdef0123456789abcdef0123");
    for index in 0..60 {
        let text = if index == 59 {
            format!("last turn with {token} inside")
        } else {
            format!("turn number {index}")
        };
        let kind = if index % 2 == 0 {
            AppendKind::User
        } else {
            AppendKind::Assistant
        };
        append(&deps, &session, kind, &text, &format!("key-{index}"));
    }

    // Default: 20 turns, the right tail, an earlier-turn summary, no token.
    let context = session_context(&deps, &store, &session, None).expect("context");
    let turns = context["turns"].as_array().expect("turns");
    assert_eq!(turns.len(), 20);
    assert_eq!(context["turns_total"], 60);
    assert_eq!(context["truncated"], true);
    assert!(turns[19]["text"].as_str().unwrap().starts_with("last turn with"));
    assert!(turns[0]["text"].as_str().unwrap().contains("turn number 40"));
    assert_eq!(context["last_turn_seq"], context["tail_seq"]);
    assert!(
        context["summary_of_earlier"]["text"]
            .as_str()
            .unwrap()
            .contains("40 earlier turn")
    );
    let rendered = serde_json::to_string(&context).expect("json");
    assert!(!rendered.contains(&token), "token must not leave the bridge");
    assert!(!rendered.contains("p_0123456789"));

    // The cap on the number of turns.
    let capped = session_context(&deps, &store, &session, Some(10_000)).expect("context");
    assert_eq!(capped["turns"].as_array().unwrap().len(), MAX_CONTEXT_TURNS);

    // A single call stays under the byte cap even with large turns.
    for index in 0..40 {
        append(
            &deps,
            &session,
            AppendKind::Assistant,
            &"z".repeat(5_000),
            &format!("big-{index}"),
        );
    }
    let big = session_context(&deps, &store, &session, Some(MAX_CONTEXT_TURNS)).expect("context");
    assert!(serde_json::to_string(&big).unwrap().len() <= CONTEXT_MAX_BYTES);
    assert!(big["turns_omitted_for_size"].as_u64().unwrap() > 0);
    // The newest turn is always the one kept.
    assert_eq!(big["last_turn_seq"], big["tail_seq"]);
}
