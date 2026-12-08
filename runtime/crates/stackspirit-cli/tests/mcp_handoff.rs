//! Async `session_handoff` integration tests.
//!
//! A handoff starts a background capsule writer and returns a pending handle before the
//! writer's harness call finishes. Every test uses a temporary node home, a scripted
//! `opencode` binary and a slow draft so the non-blocking path is observable without
//! touching the real home, the network or a real harness.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stackspirit_protocol::{Lease, NodeName, SessionId, Surface, SurfaceId, SurfaceKind};
use stackspirit_store::{LedgerFilter, NodePaths};

const SURFACE: &str = "surf-handoff";
const WRITER_SLEEP_SECS: u64 = 3;

/// Writes a fake `opencode` binary that sleeps before returning one valid capsule draft.
fn slow_fake_opencode(env: &common::TestEnv) -> PathBuf {
    let dir = env.home_path().join("fake-bin");
    std::fs::create_dir_all(&dir).expect("fake bin dir");
    let draft = json!({
        "intent": "continue the session",
        "constraints": [],
        "decisions": [],
        "state": {"done": ["started"], "in_progress": [], "blocked": [], "next_steps": ["finish"]},
        "files": [],
        "gotchas": [],
        "open_questions": []
    });
    let events = [
        json!({
            "type": "text",
            "timestamp": 1_794_168_421_621_i64,
            "sessionID": "ses_fake",
            "part": {"text": draft.to_string()}
        }),
        json!({
            "type": "step_finish",
            "timestamp": 1_794_168_421_622_i64,
            "sessionID": "ses_fake",
            "part": {"cost": 0.0, "tokens": {"input": 1, "output": 1}, "reason": "stop"}
        }),
    ];
    let fixture = dir.join("handoff-capsule.jsonl");
    let text = events.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
    std::fs::write(&fixture, format!("{text}\n")).expect("fixture");
    let script = dir.join("opencode");
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf '%s\\n' '2.0.28'; exit 0; fi\nsleep {WRITER_SLEEP_SECS}\ncat '{}'\n",
        fixture.display()
    );
    std::fs::write(&script, body).expect("fake script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    script
}

/// Rewrites the project config to use the slow fake opencode binary.
fn configure(env: &common::TestEnv) {
    let script = slow_fake_opencode(env);
    let mut config = env.config.clone();
    config.harnesses.insert(
        "opencode".to_owned(),
        stackspirit_protocol::HarnessConfig {
            binary: Some(script.display().to_string()),
            ..stackspirit_protocol::HarnessConfig::default()
        },
    );
    std::fs::write(
        env.project_path().join("stackspirit.toml"),
        toml::to_string_pretty(&config).expect("config"),
    )
    .expect("write config");
}

/// Creates a session with an executor and returns its id.
fn create_session(env: &common::TestEnv) -> String {
    let (code, stdout, stderr) = env.run(&[
        "session",
        "new",
        "--title",
        "async handoff test",
        "--executor",
        "opencode:deepseek/deepseek-flash#max",
    ]);
    assert_eq!(code, 0, "session new failed: {stderr}");
    let id = stdout.trim().to_owned();
    SessionId::parse(&id).expect("session id");
    id
}

/// Returns a lease token with the schema's required 52 characters.
fn lease_token(label: &str) -> String {
    let mut token = label.to_owned();
    while token.len() < 52 {
        token.push('x');
    }
    token.truncate(52);
    token
}

/// Takes the session lease for [`SURFACE`].
fn take_lease(env: &common::TestEnv, session: &str, token: &str, holder: &str) {
    let id = SessionId::parse(session).expect("session id");
    let store = env.store();
    let now = store.clock().now();
    let surface_id = SurfaceId(SURFACE.to_owned());
    store
        .upsert_surface(&Surface {
            id: surface_id.clone(),
            kind: SurfaceKind::Mcp,
            node: NodeName::parse("local").expect("node"),
            holder: holder.to_owned(),
            app: Some("stackspirit".to_owned()),
            cwd: None,
            metadata: json!({}),
            created_at: now,
            last_seen_at: now,
        })
        .expect("surface row");
    store
        .take_lease(&Lease {
            session_id: id,
            surface_id: Some(surface_id),
            surface_kind: SurfaceKind::Mcp,
            node: NodeName::parse("local").expect("node"),
            holder: holder.to_owned(),
            token: token.to_owned(),
            acquired_at: now,
            heartbeat_at: now,
        })
        .expect("take lease");
}

/// Writes the lease token file.
fn token_file(env: &common::TestEnv, token: &str) -> PathBuf {
    let path = env.home_path().join("lease.token");
    std::fs::write(&path, format!("{token}\n")).expect("token file");
    path
}

/// Runs the home MCP server in-process with scripted stdin.
fn run_mcp(env: &common::TestEnv, session: &str, token: &Path, input: &str) -> (i32, String, String) {
    let args = vec![
        "stackspirit".to_owned(),
        "--home".to_owned(),
        env.home_path().display().to_string(),
        "--project".to_owned(),
        env.project_path().display().to_string(),
        "mcp".to_owned(),
        "--session".to_owned(),
        session.to_owned(),
        "--surface".to_owned(),
        SURFACE.to_owned(),
        "--token-file".to_owned(),
        token.display().to_string(),
    ];
    let mut io = stackspirit_cli::BufferIo::new(input);
    let code = stackspirit_cli::run(args, &mut io);
    (code, io.stdout(), io.stderr())
}

/// One JSON-RPC request line.
fn request(id: u64, method: &str, params: Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    }))
    .expect("request JSON")
}

/// One `tools/call` request line.
fn tool_call(id: u64, name: &str, arguments: Value) -> String {
    request(id, "tools/call", json!({"name": name, "arguments": arguments}))
}

/// Parses the server's newline-delimited output.
fn responses(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("bad JSON line {line:?}: {error}")))
        .collect()
}

/// Returns the response with `id`.
fn response(values: &[Value], id: u64) -> &Value {
    values
        .iter()
        .find(|value| value.get("id").and_then(Value::as_u64) == Some(id))
        .unwrap_or_else(|| panic!("no response id {id} in {values:?}"))
}

/// Returns the parsed tool result text.
fn tool_text(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no tool text in {response}"));
    serde_json::from_str(text).unwrap_or_else(|error| panic!("tool text is not JSON ({error}): {text:?}"))
}

#[test]
fn session_handoff_returns_pending_and_polls_to_a_written_capsule() {
    let env = common::TestEnv::new();
    configure(&env);
    let session = create_session(&env);
    let token = lease_token("owner");
    take_lease(&env, &session, &token, "laptop");
    let token_path = token_file(&env, &token);
    let session_id = SessionId::parse(&session).expect("session id");
    let requested_at_seq = env.store().require_session(&session_id).expect("session row").last_seq;

    let input = format!(
        "{}\n",
        tool_call(1, "session_handoff", json!({"reason": "async handoff test"}))
    );
    let started = Instant::now();
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    let elapsed = started.elapsed();
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let pending = tool_text(response(&values, 1));
    let pending_id = pending["pending_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no pending_id in {pending}"))
        .to_owned();
    assert_eq!(pending["status"], "pending", "{pending}");
    assert_eq!(pending["pending"], true, "{pending}");
    assert_eq!(pending["session"], session, "{pending}");
    assert_eq!(pending["requested_at_seq"], requested_at_seq, "{pending}");
    assert!(pending_id.starts_with("handoff_"), "{pending}");
    assert!(
        elapsed < Duration::from_secs(WRITER_SLEEP_SECS),
        "session_handoff blocked for {elapsed:?} while the writer slept"
    );

    // `session_context` shows the in-flight handle while the writer is still running.
    let input = format!("{}\n", tool_call(1, "session_context", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let context = tool_text(response(&responses(&stdout), 1));
    assert_eq!(context["pending_handoff"]["pending_id"], pending_id, "{context}");

    let mut polls = 0;
    let ready = loop {
        let input = format!(
            "{}\n",
            tool_call(
                1,
                "session_handoff",
                json!({"pending_id": pending_id.as_str(), "session": session})
            )
        );
        let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
        assert_eq!(code, 0, "{stderr}");
        let values = responses(&stdout);
        let call = response(&values, 1);
        assert_eq!(call["result"]["isError"], false, "{call}");
        let status = tool_text(call);
        if status["status"] == "ready" {
            break status;
        }
        assert_eq!(status["status"], "pending", "{status}");
        polls += 1;
        assert!(polls < 100, "the handoff never finished: {status}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(ready["pending"], false, "{ready}");
    assert_eq!(ready["pending_id"], pending_id, "{ready}");
    assert_eq!(ready["session"], session, "{ready}");
    let capsule_id = ready["capsule_id"].as_str().expect("capsule id").to_owned();
    assert!(capsule_id.starts_with("cap_"), "{ready}");
    let at_seq = ready["at_seq"].as_u64().expect("at_seq");

    let store = env.store();
    let capsule = store
        .latest_capsule(&session_id)
        .expect("capsule query")
        .expect("the handoff capsule row");
    assert_eq!(capsule.capsule_id.as_str(), capsule_id, "{ready}");
    assert_eq!(capsule.at_seq, at_seq, "{ready}");
    let path = NodePaths::new(env.home_path())
        .capsules_dir(&session_id)
        .join(format!("{at_seq:010}-{}.json", capsule.capsule_id.ulid()));
    assert!(path.is_file(), "missing capsule file {}", path.display());

    let rows = store.ledger_since(&LedgerFilter::default()).expect("ledger rows");
    assert!(
        rows.iter()
            .any(|entry| entry.summary == format!("mcp wrote capsule {capsule_id} for {session}")),
        "no completion ledger row in {rows:?}"
    );
}

#[test]
fn session_handoff_refuses_a_taken_over_surface_but_polling_is_read_only() {
    let env = common::TestEnv::new();
    configure(&env);
    let session = create_session(&env);
    let session_id = SessionId::parse(&session).expect("session id");
    take_lease(&env, &session, &lease_token("phone"), "phone");
    let token_path = token_file(&env, &lease_token("laptop-stale"));

    let input = format!("{}\n", tool_call(1, "session_handoff", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let refused = response(&values, 1);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Taken over by phone"), "{text}");
    assert!(text.contains("read-only"), "{text}");

    // Polling is a read: the same non-owner token must reach the registry instead of the
    // lease gate, and an unknown id is a typed not-found rather than a takeover refusal.
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "session_handoff",
            json!({"pending_id": "handoff_missing", "session": session})
        )
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let polled = response(&values, 1);
    assert_eq!(polled["result"]["isError"], true, "{polled}");
    let text = polled["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("not_found"), "{text}");
    assert!(
        !text.contains("Taken over"),
        "polling must not hit the lease gate: {text}"
    );
    assert!(
        env.store()
            .latest_capsule(&session_id)
            .expect("capsule query")
            .is_none(),
        "a refused start must not write a capsule"
    );
}

/// Creates a home-hosted chat orchestrator whose session has the fake opencode executor.
fn create_orchestrator(env: &common::TestEnv, name: &str) -> String {
    let (code, stdout, stderr) = env.run(&[
        "orchestrator",
        "new",
        "--name",
        name,
        "--app",
        "chat",
        "--executor",
        "opencode:deepseek/deepseek-flash#max",
    ]);
    assert_eq!(code, 0, "orchestrator new failed: stdout {stdout}\nstderr {stderr}");
    let state: Value = serde_json::from_str(
        &std::fs::read_to_string(
            env.home_path()
                .join("orchestrators")
                .join(name)
                .join("orchestrator.json"),
        )
        .expect("orchestrator state"),
    )
    .expect("state json");
    state["session_id"].as_str().expect("session id").to_owned()
}

#[test]
fn orchestrator_move_home_with_hand_off_writes_a_capsule_and_releases_the_lease() {
    let env = common::TestEnv::new();
    configure(&env);
    let session = create_orchestrator(&env, "mover");
    let session_id = SessionId::parse(&session).expect("session id");
    let token = lease_token("laptop");
    take_lease(&env, &session, &token, "laptop");
    let token_path = token_file(&env, &token);

    let input = format!(
        "{}\n",
        tool_call(1, "orchestrator_move", json!({"target": "home", "hand_off": true}))
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let call = response(&responses(&stdout), 1).clone();
    assert_eq!(call["result"]["isError"], false, "{call}");
    let moved = tool_text(&call);
    assert_eq!(moved["orchestrator"], "mover", "{moved}");
    assert_eq!(moved["released"], true, "{moved}");
    assert!(moved["node"].is_null(), "{moved}");
    let capsule_id = moved["handoff"]["capsule_id"].as_str().expect("capsule id");
    assert!(capsule_id.starts_with("cap_"), "{moved}");

    let store = env.store();
    let capsule = store
        .latest_capsule(&session_id)
        .expect("capsule query")
        .expect("the handoff capsule row");
    assert_eq!(capsule.capsule_id.as_str(), capsule_id, "{moved}");
    assert!(
        store.lease(&session_id).expect("lease row").is_none(),
        "lease still held"
    );
}

#[test]
fn orchestrator_move_without_hand_off_writes_no_capsule() {
    let env = common::TestEnv::new();
    configure(&env);
    let session = create_orchestrator(&env, "mover");
    let session_id = SessionId::parse(&session).expect("session id");
    let token = lease_token("laptop");
    take_lease(&env, &session, &token, "laptop");
    let token_path = token_file(&env, &token);

    let input = format!(
        "{}\n",
        tool_call(1, "orchestrator_move", json!({"target": "home", "hand_off": false}))
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let moved = tool_text(response(&responses(&stdout), 1));
    assert!(moved["handoff"].is_null(), "{moved}");
    assert!(
        env.store()
            .latest_capsule(&session_id)
            .expect("capsule query")
            .is_none()
    );
}

#[test]
fn session_release_drops_only_the_callers_lease() {
    let env = common::TestEnv::new();
    let session = create_session(&env);
    let session_id = SessionId::parse(&session).expect("session id");
    let token = lease_token("laptop");
    take_lease(&env, &session, &token, "laptop");
    let token_path = token_file(&env, &token);

    let input = format!("{}\n", tool_call(1, "session_release", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let released = tool_text(response(&responses(&stdout), 1));
    assert_eq!(released["released"], true, "{released}");
    assert!(env.store().lease(&session_id).expect("lease row").is_none());

    // A second release is idempotent, and a lease now held elsewhere is never touched.
    take_lease(&env, &session, &lease_token("phone"), "phone");
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let again = tool_text(response(&responses(&stdout), 1));
    assert_eq!(again["released"], false, "{again}");
    assert!(env.store().lease(&session_id).expect("lease row").is_some());
}

#[test]
fn orchestrator_move_to_an_offline_node_errors_and_keeps_the_lease() {
    let env = common::TestEnv::new();
    configure(&env);
    let session = create_orchestrator(&env, "mover");
    let session_id = SessionId::parse(&session).expect("session id");
    let node = NodeName::parse("mac-studio").expect("node name");
    {
        let store = env.store();
        let old = store.clock().now().minus(Duration::from_secs(3600));
        store
            .insert_pending_node(&node, &["darwin-arm64".to_owned()], old)
            .expect("pending node");
        store
            .set_node_status(&node, stackspirit_protocol::NodeStatus::Active, "", old)
            .expect("active node");
    }
    let token = lease_token("laptop");
    take_lease(&env, &session, &token, "laptop");
    let token_path = token_file(&env, &token);

    let input = format!(
        "{}\n",
        tool_call(
            1,
            "orchestrator_move",
            json!({"target": "mac-studio", "hand_off": false})
        )
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, &token_path, &input);
    assert_eq!(code, 0, "{stderr}");
    let call = response(&responses(&stdout), 1).clone();
    assert_eq!(call["result"]["isError"], true, "{call}");
    let text = call["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("node_offline"), "{text}");
    assert!(
        env.store().lease(&session_id).expect("lease row").is_some(),
        "lease was released"
    );
}

mod universal_sessions_e2e {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use serde_json::json;
    use stackspirit_protocol::{
        Lease, NodeName, Run, RunOutcome, RunPurpose, RunRole, SessionId, SessionState, Surface, SurfaceId, SurfaceKind,
    };
    use stackspirit_store::{NodePaths, RunFinish, Store};

    use super::{
        common, configure, create_orchestrator, lease_token, response, responses, take_lease, token_file, tool_call,
        tool_text,
    };

    fn stackspirit_binary() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_stackspirit"))
    }

    fn run_mcp_surface(
        env: &common::TestEnv,
        session: &str,
        surface: &str,
        token_path: &Path,
        input: &str,
    ) -> (i32, String, String) {
        let mut child = Command::new(stackspirit_binary())
            .current_dir(env.project_path())
            .env("HOME", env.home_path())
            .env("PATH", "/usr/bin:/bin")
            .env("TMUX_TMPDIR", env.home_path())
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("STACKSPIRIT_CONTROL_HOME")
            .env_remove("STACKSPIRIT_SURFACE_TOKEN")
            .args([
                "--home",
                &env.home_path().display().to_string(),
                "mcp",
                "--session",
                session,
                "--surface",
                surface,
                "--token-file",
                &token_path.display().to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn stackspirit mcp");

        use std::io::Write;
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write mcp stdin");
        let out = child.wait_with_output().expect("wait mcp");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    }

    fn take_lease_kind(env: &common::TestEnv, session: &str, token: &str, holder: &str, kind: SurfaceKind) {
        let store = env.store();
        let id = SessionId::parse(session).expect("session id");
        let now = store.clock().now();
        let surface_id = SurfaceId(format!("surf-{holder}"));
        store
            .upsert_surface(&Surface {
                id: surface_id.clone(),
                kind,
                node: NodeName::parse("local").expect("node"),
                holder: holder.to_owned(),
                app: Some("stackspirit".to_owned()),
                cwd: None,
                metadata: json!({}),
                created_at: now,
                last_seen_at: now,
            })
            .expect("surface row");
        store
            .take_lease(&Lease {
                session_id: id,
                surface_id: Some(surface_id),
                surface_kind: kind,
                node: NodeName::parse("local").expect("node"),
                holder: holder.to_owned(),
                token: token.to_owned(),
                acquired_at: now,
                heartbeat_at: now,
            })
            .expect("take lease");
    }

    fn fast_fake_opencode(env: &common::TestEnv) -> PathBuf {
        let dir = env.home_path().join("fake-bin-fast");
        std::fs::create_dir_all(&dir).expect("fake bin dir");
        let draft = json!({
            "intent": "continue universal session",
            "constraints": ["keep secrets redacted"],
            "decisions": [],
            "state": {"done": ["initial setup"], "in_progress": [], "blocked": [], "next_steps": ["verify E2E"]},
            "files": [],
            "gotchas": [],
            "open_questions": []
        });
        let events = [
            json!({
                "type": "text",
                "timestamp": 1_794_168_421_621_i64,
                "sessionID": "ses_fake",
                "part": {"text": draft.to_string()}
            }),
            json!({
                "type": "step_finish",
                "timestamp": 1_794_168_421_622_i64,
                "sessionID": "ses_fake",
                "part": {"cost": 0.0, "tokens": {"input": 1, "output": 1}, "reason": "stop"}
            }),
        ];
        let fixture = dir.join("capsule.jsonl");
        let text = events.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
        std::fs::write(&fixture, format!("{text}\n")).expect("fixture");
        let script = dir.join("opencode");
        let body = format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then printf '%s\\n' '2.0.28'; exit 0; fi\ncat '{}'\n",
            fixture.display()
        );
        std::fs::write(&script, body).expect("fake script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut config = env.config.clone();
        config.harnesses.insert(
            "opencode".to_owned(),
            stackspirit_protocol::HarnessConfig {
                binary: Some(script.display().to_string()),
                ..stackspirit_protocol::HarnessConfig::default()
            },
        );
        std::fs::write(
            env.project_path().join("stackspirit.toml"),
            toml::to_string_pretty(&config).expect("config"),
        )
        .expect("write config");
        script
    }

    #[test]
    fn e2e_one_call_bounded_session_resume_and_two_step_stop_active_takeover() {
        let env = common::TestEnv::new();
        fast_fake_opencode(&env);
        let session = super::create_session(&env);
        let session_id = SessionId::parse(&session).expect("session id");

        // Surface A ("laptop") holds the initial lease and appends 4 turn-pairs.
        let laptop_tok = lease_token("laptop-e2e");
        take_lease(&env, &session, &laptop_tok, "laptop");
        let laptop_tok_path = token_file(&env, &laptop_tok);

        let mut append_input = String::new();
        for i in 1..=4 {
            append_input.push_str(&format!(
                "{}\n",
                tool_call(
                    i,
                    "session_append",
                    json!({
                        "user_text": format!("User question {i}"),
                        "assistant_text": format!("Assistant answer {i}"),
                        "idempotency_key": format!("turn-pair-{i}"),
                    })
                )
            ));
        }
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &laptop_tok_path, &append_input);
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(responses(&stdout).len(), 4);

        // 1-call bounded takeover from idle Surface A -> Surface B ("phone").
        let phone_tok = lease_token("phone-e2e");
        let phone_tok_path = token_file(&env, &phone_tok);
        let resume_1call = format!(
            "{}\n",
            tool_call(1, "session_resume", json!({"takeover": true, "turns": 2}))
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-phone", &phone_tok_path, &resume_1call);
        assert_eq!(code, 0, "{stderr}");
        let ctx = tool_text(response(&responses(&stdout), 1));
        assert_eq!(ctx["is_owner"], true, "{ctx}");
        assert_eq!(ctx["context"]["truncated"], true, "{ctx}");
        let turns = ctx["context"]["turns"].as_array().expect("turns array");
        assert_eq!(turns.len(), 2, "bounded to 2 turns: {ctx}");
        assert!(!stdout.contains(&phone_tok), "token must stay private");
        assert!(!stdout.contains(&laptop_tok), "old token must stay private");

        // Simulate an active turn on Surface B ("opencode" desktop) and test 2-step stop_active takeover.
        let oc_tok = lease_token("opencode-e2e");
        take_lease_kind(&env, &session, &oc_tok, "opencode", SurfaceKind::OpencodeDesktop);
        let paths = NodePaths::new(env.home_path());
        let project = env
            .store()
            .require_session(&session_id)
            .expect("row")
            .project
            .unwrap_or_else(|| {
                stackspirit_protocol::ProjectName::parse(stackspirit_store::RESERVED_NODE_PROJECT).expect("name")
            });
        Store::create_project_db(&paths, &project).expect("project db");
        let project_store = Store::open_with_project(&paths, &project).expect("project store");
        env.store()
            .set_session_state(&session_id, SessionState::Running, None)
            .expect("running");
        let mut child = Command::new("sleep").arg("60").process_group(0).spawn().expect("sleep");
        let run_id = stackspirit_protocol::RunId::new();
        project_store
            .insert_run(&Run {
                id: run_id.clone(),
                job_id: None,
                session_id: Some(session_id.clone()),
                role: RunRole::Worker,
                purpose: RunPurpose::Continue,
                profile: None,
                rung: 0,
                executor: None,
                provider: None,
                node: NodeName::parse("local").expect("node"),
                native_session_id: None,
                pid: Some(child.id()),
                window: None,
                cwd: None,
                started_at: env.store().clock().now(),
                ended_at: None,
                exit_code: None,
                outcome: None,
                limit_kind: None,
                cost: stackspirit_protocol::Cost::unknown(),
                detail: String::new(),
            })
            .expect("insert run");

        // Step 1: takeover without stop_active is refused while turn is active.
        let desktop_tok = lease_token("desktop-e2e");
        let desktop_tok_path = token_file(&env, &desktop_tok);
        let step1 = format!(
            "{}\n",
            tool_call(1, "session_resume", json!({"takeover": true, "turns": 2}))
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-desktop", &desktop_tok_path, &step1);
        assert_eq!(code, 0, "{stderr}");
        let vals1 = responses(&stdout);
        let resp1 = response(&vals1, 1);
        assert_eq!(resp1["result"]["isError"], true, "{resp1}");
        let err_text = resp1["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(err_text.contains("stop_active"), "{err_text}");

        // Step 2: takeover with stop_active=true aborts the running turn, waits, then takes the lease.
        let runner_paths = paths.clone();
        let runner_project = project.clone();
        let runner_id = session_id.clone();
        let runner = std::thread::spawn(move || {
            let status = child.wait().expect("aborted child exits");
            std::thread::sleep(Duration::from_millis(200));
            let pstore = Store::open_with_project(&runner_paths, &runner_project).expect("project store");
            pstore
                .finish_run(
                    &run_id,
                    &RunFinish {
                        outcome: RunOutcome::Killed,
                        exit_code: None,
                        limit_kind: None,
                        cost: stackspirit_protocol::Cost::unknown(),
                        native_session_id: None,
                        detail: String::new(),
                    },
                )
                .expect("finish run");
            let global = Store::open(&runner_paths).expect("global");
            global
                .set_session_state(&runner_id, SessionState::Idle, None)
                .expect("idle");
            status
        });

        let step2 = format!(
            "{}\n",
            tool_call(
                1,
                "session_resume",
                json!({"takeover": true, "stop_active": true, "turns": 2})
            )
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-desktop", &desktop_tok_path, &step2);
        assert_eq!(code, 0, "{stderr}");
        let ctx2 = tool_text(response(&responses(&stdout), 1));
        assert_eq!(ctx2["is_owner"], true, "{ctx2}");
        assert_eq!(ctx2["context"]["turns"].as_array().map(|a| a.len()), Some(2), "{ctx2}");
        let status = runner.join().expect("runner");
        assert!(!status.success(), "running turn was aborted");
        let owner = env.store().ownership(&session_id).expect("owner").expect("record");
        assert_eq!(owner.lease.holder, "mcp");
    }

    #[test]
    fn e2e_turn_pair_session_append_and_clean_handoff_capsule() {
        let env = common::TestEnv::new();
        fast_fake_opencode(&env);
        let session = create_orchestrator(&env, "clean-handoff");
        let session_id = SessionId::parse(&session).expect("session id");
        let tok = lease_token("laptop-pair");
        take_lease(&env, &session, &tok, "laptop");
        let tok_path = token_file(&env, &tok);

        let pair = json!({
            "user_text": "Implement universal sessions",
            "assistant_text": "Done and verified",
            "idempotency_key": "pair-key-1",
        });
        let input = format!(
            "{}\n{}\n",
            tool_call(1, "session_append", pair.clone()),
            tool_call(2, "session_append", pair),
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &input);
        assert_eq!(code, 0, "{stderr}");
        let vals = responses(&stdout);
        let first = tool_text(response(&vals, 1));
        let second = tool_text(response(&vals, 2));
        assert_eq!(first["duplicate"], false, "{first}");
        assert_eq!(second["duplicate"], true, "{second}");

        let move_input = format!(
            "{}\n",
            tool_call(1, "orchestrator_move", json!({"target": "home", "hand_off": true}))
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &move_input);
        assert_eq!(code, 0, "{stderr}");
        let moved = tool_text(response(&responses(&stdout), 1));
        assert_eq!(moved["released"], true, "{moved}");
        let capsule = env
            .store()
            .latest_capsule(&session_id)
            .expect("capsule query")
            .expect("capsule row");
        let capsule_json = serde_json::to_string(&capsule).expect("serialize capsule");
        assert!(
            !capsule_json.contains("Taken over")
                && !capsule_json.contains("lease")
                && !capsule_json.contains("refused"),
            "capsule must not contain ownership-conflict noise: {capsule_json}"
        );
    }

    #[test]
    fn e2e_brain_model_picker_sync_and_auto_extract_on_handoff_and_compaction() {
        let env = common::TestEnv::new();
        fast_fake_opencode(&env);

        let dummy_oc_key = ["oc", "-", "e2e", "-", "testkey123456"].concat();
        let dummy_ant_key = ["sk", "-", "ant", "-", "e2e", "-", "testkey123456"].concat();
        let run_cli_json = |args: &[&str]| -> (i32, serde_json::Value, String) {
            let mut full_args = vec![
                "--home".to_owned(),
                env.home_path().display().to_string(),
                "--project".to_owned(),
                env.project_path().display().to_string(),
                "--json".to_owned(),
            ];
            full_args.extend(args.iter().map(|s| (*s).to_owned()));
            let out = Command::new(stackspirit_binary())
                .current_dir(env.project_path())
                .env("HOME", env.home_path())
                .env("PATH", "/usr/bin:/bin")
                .env("TMUX_TMPDIR", env.home_path())
                .env("OPENCODE_API_KEY", &dummy_oc_key)
                .env("ANTHROPIC_API_KEY", &dummy_ant_key)
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .args(&full_args)
                .output()
                .expect("run stackspirit cli");
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            let val = serde_json::from_str(&stdout).unwrap_or_else(|_| json!({"raw": stdout}));
            (out.status.code().unwrap_or(-1), val, stderr)
        };

        // 1. Default Brain model sync (`opencode/big-pickle`) + set + local-only.
        let (code, val, stderr) = run_cli_json(&["brain", "model", "default"]);
        assert_eq!(code, 0, "brain model default failed: {val} {stderr}");
        assert_eq!(val["model"], "opencode/big-pickle", "{val}");

        let profile_path = env
            .home_path()
            .join(".hindsight")
            .join("profiles")
            .join("stackspirit.env");
        let profile_text = std::fs::read_to_string(&profile_path).expect("hindsight profile");
        assert!(profile_text.contains("managed-by: stackspirit"), "{profile_text}");

        let (code, val, stderr) = run_cli_json(&["brain", "model", "show"]);
        assert_eq!(code, 0, "brain model show failed: {val} {stderr}");
        assert_eq!(val["mode"], "hindsight", "{val}");
        assert_eq!(val["model"], "opencode/big-pickle", "{val}");

        let (code, val, stderr) = run_cli_json(&["brain", "model", "set", "anthropic/claude-3-5-haiku-latest"]);
        assert_eq!(code, 0, "brain model set failed: {val} {stderr}");
        assert_eq!(val["model"], "anthropic/claude-3-5-haiku-latest", "{val}");

        let (code, val, stderr) = run_cli_json(&["brain", "model", "local-only"]);
        assert_eq!(code, 0, "brain model local-only failed: {val} {stderr}");
        assert_eq!(val["mode"], "local_only", "{val}");
        assert!(!profile_path.exists(), "local-only clears managed profile");

        // 2. Auto-extract on compaction + handoff, with secret redaction.
        let session = create_orchestrator(&env, "brain-extract");
        let tok = lease_token("laptop-brain");
        take_lease(&env, &session, &tok, "laptop");
        let tok_path = token_file(&env, &tok);

        let fake_key = ["sk", "-", "ant", "-", "api03", "-", "e2eSecretValue123456"].concat();
        let input = format!(
            "{}\n",
            tool_call(
                1,
                "session_append",
                json!({
                    "user_text": "Decision: always route Home chat through HomeTransport.",
                    "assistant_text": format!("Fact: Hindsight syncs provider/model ids. Never store {fake_key}."),
                    "idempotency_key": "brain-extract-1",
                })
            )
        );
        let (code, _stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &input);
        assert_eq!(code, 0, "{stderr}");

        let compact_out = Command::new(stackspirit_binary())
            .current_dir(env.project_path())
            .env("HOME", env.home_path())
            .env("PATH", "/usr/bin:/bin")
            .env("TMUX_TMPDIR", env.home_path())
            .env("STACKSPIRIT_LEASE_TOKEN", &tok)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .args([
                "--home",
                &env.home_path().display().to_string(),
                "--project",
                &env.project_path().display().to_string(),
                "session",
                "compact",
                &session,
                "--keep-turns",
                "0",
            ])
            .output()
            .expect("run session compact");
        assert!(
            compact_out.status.success(),
            "session compact failed: {}",
            String::from_utf8_lossy(&compact_out.stderr)
        );

        let move_input = format!(
            "{}\n",
            tool_call(1, "orchestrator_move", json!({"target": "home", "hand_off": true}))
        );
        let (code, _stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &move_input);
        assert_eq!(code, 0, "{stderr}");

        let (code, recall, stderr) = run_cli_json(&["brain", "recall", "HomeTransport"]);
        assert_eq!(code, 0, "brain recall failed: {stderr}");
        let recall_str = recall.to_string();
        assert!(
            recall_str.contains("HomeTransport"),
            "expected extracted HomeTransport decision in recall: {recall_str}"
        );
        assert!(
            !recall_str.contains(&fake_key),
            "secret leaked into brain recall: {recall_str}"
        );
    }

    #[test]
    fn e2e_mcp_orchestrator_move_home_workspace_tools_and_harness_capabilities() {
        let env = common::TestEnv::new();
        configure(&env);
        let session = create_orchestrator(&env, "ws-and-caps");
        let tok = lease_token("laptop-ws");
        take_lease(&env, &session, &tok, "laptop");
        let tok_path = token_file(&env, &tok);

        std::fs::create_dir_all(env.project_path().join("src")).expect("src dir");
        std::fs::write(
            env.project_path().join("src/lib.rs"),
            "pub fn universal_session_marker() -> &'static str { \"ok\" }\n",
        )
        .expect("write lib.rs");
        let fake_key = ["sk", "-", "live", "-", "e2eWorkspaceSecret987654321"].concat();
        std::fs::write(env.project_path().join(".env"), format!("OPENAI_API_KEY={fake_key}\n")).expect("write .env");

        let proj = &env.config.project.name;
        let input = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n",
            tool_call(1, "harness_capabilities", json!({})),
            tool_call(2, "workspace_list", json!({"project": proj})),
            tool_call(3, "workspace_read", json!({"project": proj, "path": "src/lib.rs"})),
            tool_call(4, "workspace_read", json!({"project": proj, "path": ".env"})),
            tool_call(5, "workspace_read", json!({"project": proj, "path": "../outside"})),
            tool_call(
                6,
                "workspace_grep",
                json!({"project": proj, "pattern": "universal_session_marker"})
            ),
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &input);
        assert_eq!(code, 0, "{stderr}");
        let vals = responses(&stdout);

        let caps = tool_text(response(&vals, 1));
        let harnesses = caps["harnesses"].as_array().expect("harnesses array");
        assert!(
            harnesses.iter().any(|h| h["id"] == "opencode"),
            "missing opencode in {caps}"
        );
        assert!(
            harnesses.iter().any(|h| h["id"] == "claude-desktop"),
            "missing claude-desktop in {caps}"
        );

        let list = response(&vals, 2);
        assert_eq!(list["result"]["isError"], false, "{list}");

        let read_ok = tool_text(response(&vals, 3));
        assert!(
            read_ok["text"]
                .as_str()
                .unwrap_or_default()
                .contains("universal_session_marker"),
            "{read_ok}"
        );

        let read_env = response(&vals, 4);
        assert_eq!(read_env["result"]["isError"], true, "{read_env}");
        assert!(!stdout.contains(&fake_key), "secret leaked in MCP output");

        let read_trav = response(&vals, 5);
        assert_eq!(read_trav["result"]["isError"], true, "{read_trav}");

        let grep_ok = tool_text(response(&vals, 6));
        assert!(grep_ok.to_string().contains("src/lib.rs"), "{grep_ok}");

        let move_in = format!(
            "{}\n",
            tool_call(1, "orchestrator_move", json!({"target": "home", "hand_off": true}))
        );
        let (code, stdout, stderr) = run_mcp_surface(&env, &session, "surf-laptop", &tok_path, &move_in);
        assert_eq!(code, 0, "{stderr}");
        let moved = tool_text(response(&responses(&stdout), 1));
        assert_eq!(moved["released"], true, "{moved}");
        assert!(moved["node"].is_null(), "{moved}");
    }
}
