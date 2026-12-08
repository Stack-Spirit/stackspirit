// `stackspirit session compact`: rolling compaction through the real binary, with the lease
// rules every session write follows. Uses a temporary home and never touches a real one.

mod common;

use std::process::{Output, Stdio};
use std::sync::Arc;

use serde_json::Value;
use stackspirit_protocol::{
    Actor, EventBody, EventSource, HarnessKind, Lease, NodeName, Note, SessionId, Surface, SurfaceId, SurfaceKind,
};
use stackspirit_store::NodePaths;
use stackspirit_store::session_log::{NewEvent, SessionLog};

const TOKEN: &str = "right-lease-tokenxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";

fn create_session(env: &common::TestEnv) -> SessionId {
    let (code, stdout, stderr) = env.run(&["session", "new", "--title", "compact test"]);
    assert_eq!(code, 0, "session new failed: {stderr}");
    SessionId::parse(stdout.trim()).expect("session id")
}

fn append_notes(env: &common::TestEnv, session: &SessionId, texts: &[String]) {
    let paths = NodePaths::new(env.home_path());
    let log = SessionLog::open(&paths, session, Arc::new(stackspirit_protocol::SystemClock)).expect("open log");
    for text in texts {
        log.append(NewEvent {
            actor: Actor::System,
            source: EventSource {
                harness: HarnessKind::Stackspirit,
                model: None,
                node: Some(NodeName::parse("local").expect("node")),
                native_session_id: None,
            },
            body: EventBody::Note(Note { text: text.clone() }),
            raw: None,
            ts: None,
        })
        .expect("append note");
    }
    log.sync().expect("sync");
}

fn take_lease(env: &common::TestEnv, session: &SessionId, token: &str) {
    let store = env.store();
    let now = store.clock().now();
    let surface = SurfaceId("surf-cli".to_owned());
    store
        .upsert_surface(&Surface {
            id: surface.clone(),
            kind: SurfaceKind::Mcp,
            node: NodeName::parse("local").expect("node"),
            holder: "laptop".to_owned(),
            app: Some("stackspirit".to_owned()),
            cwd: None,
            metadata: serde_json::json!({}),
            created_at: now,
            last_seen_at: now,
        })
        .expect("surface");
    store
        .take_lease(&Lease {
            session_id: session.clone(),
            surface_id: Some(surface),
            surface_kind: SurfaceKind::Mcp,
            node: NodeName::parse("local").expect("node"),
            holder: "laptop".to_owned(),
            token: token.to_owned(),
            acquired_at: now,
            heartbeat_at: now,
        })
        .expect("take lease");
}

fn run_process(env: &common::TestEnv, token: Option<&str>, args: &[&str]) -> Output {
    let mut command = env.command(env!("CARGO_BIN_EXE_stackspirit"));
    command
        .env_remove("STACKSPIRIT_LEASE_TOKEN")
        .arg("--home")
        .arg(env.home_path())
        .arg("--project")
        .arg(env.project_path())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(token) = token {
        command.env("STACKSPIRIT_LEASE_TOKEN", token);
    }
    command.output().expect("run stackspirit")
}

fn notes(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{prefix} {index}")).collect()
}

#[test]
fn compact_with_the_lease_folds_and_rolls() {
    let env = common::TestEnv::new();
    let session = create_session(&env);
    take_lease(&env, &session, TOKEN);
    let secret = format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000");
    let mut turns = notes("early", 14);
    turns.push(format!("leaked {secret}"));
    append_notes(&env, &session, &turns);
    let id = session.as_str();

    let output = run_process(
        &env,
        Some(TOKEN),
        &["--json", "session", "compact", id, "--keep-turns", "4"],
    );
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let first: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(first["noop"], false, "{first}");
    assert_eq!(first["folded_turns"], 11, "{first}");
    assert_eq!(first["kept_turns"], 4, "{first}");
    let first_capsule = first["capsule_id"].as_str().expect("capsule id").to_owned();

    // The raw log is preserved and the row points at the compact capsule.
    assert!(NodePaths::new(env.home_path()).log_path(&session).is_file());
    let store = env.store();
    let row = store.require_session(&session).expect("row");
    assert_eq!(
        row.last_capsule_id.as_ref().map(ToString::to_string),
        Some(first_capsule.clone())
    );
    assert!(store.lifecycle_compacted_at(&session).expect("compacted_at").is_some());
    let capsule = store.latest_capsule(&session).expect("capsule").expect("some");
    assert_eq!(serde_json::to_value(capsule.trigger).expect("trigger"), "compact");
    assert!(!serde_json::to_string(&capsule).expect("json").contains(&secret));

    // More turns, then a second compaction supersedes the first.
    append_notes(&env, &session, &notes("late", 10));
    let output = run_process(
        &env,
        Some(TOKEN),
        &["--json", "session", "compact", id, "--keep-turns", "4"],
    );
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let second: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(second["superseded_capsule_id"], first_capsule, "{second}");
    assert_ne!(second["capsule_id"], first["capsule_id"]);

    // Nothing left to fold.
    let output = run_process(&env, Some(TOKEN), &["session", "compact", id, "--keep-turns", "4"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("nothing to compact"));

    // The raw log is still readable after compaction.
    let (code, _, stderr) = env.run(&["session", "show", id, "--events", "3"]);
    assert_eq!(code, 0, "{stderr}");
}

#[test]
fn compact_without_the_lease_is_refused_and_writes_nothing() {
    let env = common::TestEnv::new();
    let session = create_session(&env);
    take_lease(&env, &session, TOKEN);
    append_notes(&env, &session, &notes("turn", 20));
    let id = session.as_str();

    for token in [None, Some("wrong-lease-tokenxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx")] {
        let output = run_process(&env, token, &["session", "compact", id, "--keep-turns", "2"]);
        assert!(!output.status.success(), "a non-owner must be refused");
        let store = env.store();
        assert!(store.latest_capsule(&session).expect("capsule").is_none());
        assert!(store.lifecycle_compacted_at(&session).expect("compacted_at").is_none());
    }
}

#[test]
fn compact_rejects_an_unbounded_keep_turns() {
    let env = common::TestEnv::new();
    let session = create_session(&env);
    take_lease(&env, &session, TOKEN);
    let output = run_process(
        &env,
        Some(TOKEN),
        &["session", "compact", session.as_str(), "--keep-turns", "99999"],
    );
    assert!(!output.status.success());
}
