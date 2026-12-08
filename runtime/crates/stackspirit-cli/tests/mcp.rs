// `stackspirit mcp` integration tests.
//
// Every test uses a temporary node home and project, a scripted stdio client and never
// touches the real `~/.stackspirit`, the default tmux server, the network or a real harness.
//
// The crate root lists every test target explicitly; this suite has no owning `Cargo.toml`
// entry, so `src/mcp/tests.rs` includes the same file as a lib unit-test module. The
// fixture below is deliberately self-contained so both compilation modes see the same
// tests.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stackspirit_cli::BufferIo;
use stackspirit_protocol::{
    Actor, Capsule, CapsuleState, CapsuleTrigger, EventBody, EventSource, Executor, ExecutorRef, HarnessKind, InboxId,
    InboxItem, InboxKind, InboxState, Job, JobId, JobKind, JobState, Lease, NewJob, Node, NodeName, Note, Project,
    Role, SessionId, StackspiritConfig, Surface, SurfaceId, SurfaceKind, Timestamp,
};
use stackspirit_store::session_log::{NewEvent, SessionLog};
use stackspirit_store::{LedgerFilter, NodePaths, StateChange, Store};
use tempfile::TempDir;

/// One temporary node home and project.
struct TestEnv {
    home: TempDir,
    project: TempDir,
    config: StackspiritConfig,
}

impl TestEnv {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let project = tempfile::tempdir().expect("temp project");
        let config = StackspiritConfig::with_defaults_for_tests();
        let text = toml::to_string_pretty(&config).expect("config serialises");
        std::fs::write(project.path().join("stackspirit.toml"), text).expect("write stackspirit.toml");
        std::fs::create_dir_all(project.path().join(".stackspirit/jobs")).expect("jobs dir");

        let paths = NodePaths::new(home.path());
        let store = Store::open(&paths).expect("store opens");
        let now = store.clock().now();
        store
            .upsert_node(&Node {
                name: NodeName::parse("local").expect("local slug"),
                ssh_target: None,
                is_local: true,
                capabilities: json!({}),
                last_seen_at: Some(now),
                created_at: now,
            })
            .expect("node row");
        store
            .upsert_project(&Project {
                name: config.project.name.clone(),
                path: project.path().display().to_string(),
                remote_url: None,
                default_branch: "main".to_owned(),
                config: serde_json::to_value(&config).expect("config json"),
                created_at: now,
                updated_at: now,
            })
            .expect("project row");
        Self { home, project, config }
    }

    fn home_path(&self) -> &Path {
        self.home.path()
    }

    fn project_path(&self) -> &Path {
        self.project.path()
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut full = vec![
            "stackspirit".to_owned(),
            "--home".to_owned(),
            self.home.path().display().to_string(),
            "--project".to_owned(),
            self.project.path().display().to_string(),
        ];
        full.extend(args.iter().map(|value| (*value).to_owned()));
        let mut io = BufferIo::new("");
        let code = stackspirit_cli::run(full, &mut io);
        (code, io.stdout(), io.stderr())
    }

    fn store(&self) -> Store {
        Store::open(&NodePaths::new(self.home.path())).expect("store opens")
    }

    fn insert_job(&self, id: &str, title: &str, kind: JobKind, needs: &[&str]) -> Job {
        let store = self.store();
        let new = NewJob {
            id: JobId::parse(id).expect("job id"),
            title: title.to_owned(),
            kind,
            role: Role::Worker,
            profile: None,
            needs: needs.iter().map(|need| JobId::parse(need).expect("need id")).collect(),
            owns: Vec::new(),
            reads: Vec::new(),
            gates: None,
            priority: None,
            loop_: None,
            brief_text: None,
        };
        store
            .insert_job(&self.config.project.name, &new, "test")
            .expect("insert job")
    }

    /// Moves a job into `state` through the store's normal transition row.
    fn set_job_state(&self, job: &Job, state: JobState) {
        self.store()
            .set_job_state(
                &job.id,
                state,
                &StateChange {
                    note: None,
                    parked_reason: None,
                },
            )
            .expect("set job state");
    }
}

/// Runs the MCP server in-process with scripted stdin and returns `(code, stdout, stderr)`.
fn run_mcp(env: &TestEnv, session: &str, surface: &str, token_file: &Path, input: &str) -> (i32, String, String) {
    run_mcp_as("stackspirit", env, session, surface, token_file, input)
}

/// Like [`run_mcp`], invoked under the given binary name (`stackspirit` or `stackspirit`).
fn run_mcp_as(
    program: &str,
    env: &TestEnv,
    session: &str,
    surface: &str,
    token_file: &Path,
    input: &str,
) -> (i32, String, String) {
    let args = vec![
        program.to_owned(),
        "--home".to_owned(),
        env.home_path().display().to_string(),
        "--project".to_owned(),
        env.project_path().display().to_string(),
        "mcp".to_owned(),
        "--session".to_owned(),
        session.to_owned(),
        "--surface".to_owned(),
        surface.to_owned(),
        "--token-file".to_owned(),
        token_file.display().to_string(),
    ];
    let mut io = BufferIo::new(input);
    let code = stackspirit_cli::run(args, &mut io);
    (code, io.stdout(), io.stderr())
}

/// A valid 26-character surface ULID for proxy tests.
const PROXY_SURFACE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// Runs the local MCP proxy in-process against a temporary home with no database.
fn run_mcp_proxy(home: &Path, socket: &Path, surface: &str, input: &str) -> (i32, String, String) {
    let args = vec![
        "stackspirit".to_owned(),
        "--home".to_owned(),
        home.display().to_string(),
        "mcp".to_owned(),
        "--agent-socket".to_owned(),
        socket.display().to_string(),
        "--surface".to_owned(),
        surface.to_owned(),
    ];
    let mut io = BufferIo::new(input);
    let code = stackspirit_cli::run(args, &mut io);
    (code, io.stdout(), io.stderr())
}

/// Writes the `surfaces/<id>/session` binding the proxy reads next to the socket.
fn bind_surface_session(state_dir: &Path, surface: &str, session: &SessionId) {
    let dir = state_dir.join("surfaces").join(surface);
    std::fs::create_dir_all(&dir).expect("surface dir");
    std::fs::write(dir.join("session"), session.to_string()).expect("session binding");
}

/// Binds a private fake agent socket.
fn bind_fake_agent_socket(path: &Path) -> UnixListener {
    let listener = UnixListener::bind(path).expect("bind fake agent socket");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("socket mode");
    listener
}

/// Serves one tool call with `respond`, then watches briefly for a retry.
///
/// Returns the request the proxy sent and the number of accepted connections.
fn serve_one_call(
    listener: UnixListener,
    respond: impl FnOnce(Value) -> Value + Send + 'static,
) -> (std::thread::JoinHandle<Value>, Arc<AtomicUsize>) {
    listener.set_nonblocking(true).expect("nonblocking listener");
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&hits);
    let handle = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(accepted) => break accepted,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "the proxy did not connect to the fake agent socket"
                    );
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("fake agent socket accept failed: {error}"),
            }
        };
        counter.fetch_add(1, Ordering::SeqCst);
        let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("read socket request");
        let request: Value = serde_json::from_str(&line).expect("socket request JSON");
        let mut bytes = serde_json::to_vec(&respond(request.clone())).expect("response JSON");
        bytes.push(b'\n');
        stream.write_all(&bytes).expect("write socket response");
        stream.flush().expect("flush socket response");
        // A write must never be retried; give an immediate retry a chance to show up.
        let grace = Instant::now() + Duration::from_millis(100);
        while Instant::now() < grace {
            match listener.accept() {
                Ok(_) => {
                    counter.fetch_add(1, Ordering::SeqCst);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        request
    });
    (handle, hits)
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

/// Creates a session and returns its id.
fn create_session(env: &TestEnv) -> String {
    let (code, stdout, stderr) = env.run(&[
        "session",
        "new",
        "--title",
        "mcp test",
        "--executor",
        "opencode:deepseek/deepseek-flash#max",
    ]);
    assert_eq!(code, 0, "session new failed: {stderr}");
    let id = stdout.trim().to_owned();
    SessionId::parse(&id).expect("session id");
    id
}

/// Creates an idle session with no executor and returns its id.
fn create_idle_session(env: &TestEnv) -> String {
    let (code, stdout, stderr) = env.run(&["session", "new", "--title", "idle mcp test"]);
    assert_eq!(code, 0, "session new failed: {stderr}");
    let id = stdout.trim().to_owned();
    SessionId::parse(&id).expect("session id");
    id
}

/// Takes a lease with the given token and holder.
fn take_lease(env: &TestEnv, session: &str, token: &str, holder: &str) {
    take_lease_kind(env, session, token, holder, SurfaceKind::Mcp);
}

/// Takes a lease as a surface of `kind`.
fn take_lease_kind(env: &TestEnv, session: &str, token: &str, holder: &str, kind: SurfaceKind) {
    let id = SessionId::parse(session).expect("session id");
    let store = env.store();
    let now = store.clock().now();
    let surface_id = SurfaceId("surf-test".to_owned());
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

/// Returns a lease token with the schema's required 52 characters.
fn lease_token(label: &str) -> String {
    let mut token = label.to_owned();
    while token.len() < 52 {
        token.push('x');
    }
    token.truncate(52);
    token
}

/// Writes the lease token file.
fn token_file(env: &TestEnv, token: &str) -> PathBuf {
    let path = env.home_path().join("lease.token");
    std::fs::write(&path, format!("{token}\n")).expect("token file");
    path
}

/// Appends `count` note events to the session log and returns the last sequence number.
fn append_note_events(env: &TestEnv, session: &str, count: usize) -> u64 {
    let id = SessionId::parse(session).expect("session id");
    let paths = NodePaths::new(env.home_path());
    let log = SessionLog::open(&paths, &id, std::sync::Arc::new(stackspirit_protocol::SystemClock)).expect("open log");
    for index in 0..count {
        log.append(NewEvent {
            actor: Actor::System,
            source: EventSource {
                harness: HarnessKind::Stackspirit,
                model: None,
                node: Some(NodeName::parse("local").expect("node")),
                native_session_id: None,
            },
            body: EventBody::Note(Note {
                text: format!("mcp resume event {index}"),
            }),
            raw: None,
            ts: None,
        })
        .expect("append note event");
    }
    let last = log.last_seq();
    log.sync().expect("sync log");
    last
}

/// Inserts a manual capsule row covering the session events through `at_seq`.
fn insert_resume_capsule(env: &TestEnv, session: &str, at_seq: u64) {
    let capsule = Capsule {
        version: stackspirit_protocol::CAPSULE_VERSION,
        capsule_id: stackspirit_protocol::CapsuleId::new(),
        session_id: SessionId::parse(session).expect("session id"),
        created_at: Timestamp::now(),
        at_seq,
        trigger: CapsuleTrigger::Manual,
        from: ExecutorRef {
            executor: Executor::parse("opencode:deepseek/deepseek-flash").expect("executor"),
            node: Some(NodeName::parse("local").expect("node")),
        },
        intent: "resume test".to_owned(),
        constraints: Vec::new(),
        decisions: Vec::new(),
        state: CapsuleState::default(),
        files: Vec::new(),
        gotchas: Vec::new(),
        open_questions: Vec::new(),
        telemetry: Default::default(),
    };
    env.store()
        .insert_capsule(&capsule, "resume-test-capsule.json")
        .expect("insert capsule");
}

/// Returns the built `stackspirit` binary, including when this file runs as a lib unit test.
///
/// Integration tests get `CARGO_BIN_EXE_stackspirit`. The same file is also included as a
/// library unit-test module, where Cargo does not set it and the test executable can sit
/// in a build-script directory (`target/debug/build/stackspirit-cli/<hash>/out`), so the target
/// directory comes from the manifest first and every candidate is checked before use.
fn stackspirit_binary() -> PathBuf {
    if let Some(path) = option_env!("CARGO_BIN_EXE_stackspirit").map(PathBuf::from) {
        if path.is_file() {
            return path;
        }
    }
    let target = stackspirit_target_dir();
    let name = stackspirit_exe_name();
    let mut candidates: Vec<PathBuf> = ["debug", "release"]
        .iter()
        .map(|profile| target.join(profile).join(&name))
        .collect();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent().and_then(Path::parent) {
            candidates.push(dir.join(&name));
        }
    }
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return found.clone();
    }
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        // `cargo test --lib` does not rebuild the binary the test runs. Build it once so
        // the tests always exercise the code compiled from this checkout.
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let _ = Command::new(cargo)
            .args(["build", "--bin", "stackspirit"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status();
    });
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return found.clone();
    }
    panic!(
        "stackspirit binary not found at {}; run `cargo build --bin stackspirit` first",
        candidates[0].display()
    );
}

/// The target directory Cargo used for this checkout.
fn stackspirit_target_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() { dir } else { manifest.join(dir) }
        }
        None => manifest.join("target"),
    }
}

/// The host binary name.
fn stackspirit_exe_name() -> String {
    format!("stackspirit{}", std::env::consts::EXE_SUFFIX)
}

/// A temporary control machine with a fake `ssh` that answers the routed calls.
struct ControlEnv {
    root: TempDir,
    control: PathBuf,
    token: PathBuf,
    bin: PathBuf,
    args: PathBuf,
    stdin: PathBuf,
    session: String,
    refuse: bool,
}

impl ControlEnv {
    /// Creates the control directory, token file and fake `ssh`.
    fn new(refuse: bool) -> Self {
        let root = tempfile::tempdir().expect("temp control root");
        let control = root.path().join("control");
        let home = root.path().join("home");
        let bin = root.path().join("bin");
        let tmux = root.path().join("tmux");
        for dir in [&control, &home, &bin, &tmux] {
            std::fs::create_dir_all(dir).expect("control dir");
        }
        let config = json!({
            "role": "control",
            "home": "stackspirit-home",
            "ssh_target": "fake.example",
            "remote_home": "/home/fake/.stackspirit",
            "created_at": Timestamp::now().as_rfc3339(),
        });
        std::fs::write(
            control.join("control.json"),
            serde_json::to_vec_pretty(&config).expect("control json"),
        )
        .expect("control.json");

        let token = control.join("lease.token");
        std::fs::write(&token, format!("{}\n", lease_token("control"))).expect("control token");

        let args = root.path().join("ssh-args");
        let stdin = root.path().join("ssh-stdin");
        let ssh = bin.join("ssh");
        let script = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_SSH_ARGS"
case " $* " in
  *" -N "*)
    sleep 30
    exit 0
    ;;
esac
head -n 4 > "$FAKE_SSH_STDIN"
if [ -n "${FAKE_SSH_REFUSE:-}" ]; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"refused: Taken over by phone at 14:05. This surface is now read-only (follow mode)."}],"isError":true}}'
elif grep -q '"secret_request"' "$FAKE_SSH_STDIN"; then
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"name\":\"DEEPSEEK_API_KEY\",\"url\":\"http://127.0.0.1:45555/s/faketoken\",\"expires_at\":\"2099-01-01T00:00:00.000Z\",\"single_use\":true}"}],"isError":false}}'
else
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"ok\":true}"}],"isError":false}}'
fi
cat > /dev/null
exit 0
"#;
        std::fs::write(&ssh, script).expect("fake ssh");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod fake ssh");

        Self {
            root,
            control,
            token,
            bin,
            args,
            stdin,
            session: SessionId::new().to_string(),
            refuse,
        }
    }

    /// Builds one control-machine `stackspirit` command with an isolated environment.
    fn command(&self) -> Command {
        let mut command = Command::new(stackspirit_binary());
        command
            .current_dir(self.root.path())
            .env("HOME", self.root.path().join("home"))
            .env("STACKSPIRIT_CONTROL_HOME", &self.control)
            .env("TMUX_TMPDIR", self.root.path().join("tmux"))
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap_or_default()),
            )
            .env("FAKE_SSH_ARGS", &self.args)
            .env("FAKE_SSH_STDIN", &self.stdin)
            .env_remove("STACKSPIRIT_HOME")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        if self.refuse {
            command.env("FAKE_SSH_REFUSE", "1");
        } else {
            command.env_remove("FAKE_SSH_REFUSE");
        }
        command
    }

    /// Runs the control MCP server with scripted stdin.
    fn mcp(&self, input: &str) -> (i32, String, String) {
        let mut child = self
            .command()
            .args([
                "mcp",
                "--session",
                &self.session,
                "--surface",
                "control-surface",
                "--token-file",
                self.token.to_str().expect("token path"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn control stackspirit mcp");
        if let Some(stdin) = child.stdin.as_mut() {
            stdin.write_all(input.as_bytes()).expect("write MCP stdin");
        }
        drop(child.stdin.take());
        let output = child.wait_with_output().expect("control MCP output");
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// Returns the recorded fake-ssh argv text.
    fn ssh_args(&self) -> String {
        std::fs::read_to_string(&self.args).unwrap_or_default()
    }

    /// Returns the recorded fake-ssh stdin text.
    fn ssh_stdin(&self) -> String {
        std::fs::read_to_string(&self.stdin).unwrap_or_default()
    }

    /// Returns the control machine's tunnel records.
    fn tunnels(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.control.join("tunnels.json")).unwrap_or_default();
        if text.trim().is_empty() {
            return Vec::new();
        }
        serde_json::from_str(&text).expect("tunnels JSON")
    }
}

impl Drop for ControlEnv {
    fn drop(&mut self) {
        for tunnel in self.tunnels() {
            if let Some(pid) = tunnel["pid"].as_u64() {
                let _ = Command::new("kill")
                    .args(["-TERM", "--", &format!("-{pid}")])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

#[test]
fn mcp_initialize_and_tools_list() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let input = format!(
        "{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
        request(2, "tools/list", json!({})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let init = response(&values, 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "stackspirit");
    assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
    let tool_list = response(&values, 2)["result"]["tools"].as_array().expect("tools array");
    let dashboard = tool_list
        .iter()
        .find(|tool| tool["name"] == "fleet_dashboard")
        .expect("fleet_dashboard tool");
    assert_eq!(
        dashboard["_meta"]["ui"]["resourceUri"], "ui://stackspirit/fleet-status",
        "the tool must link its MCP App resource: {dashboard}"
    );
    assert_eq!(
        dashboard["_meta"]["com.google.antigravity/ui"]["entrypoints"],
        json!([
            {"type": "aux_pane", "title": "StackSpirit"},
            {"type": "global", "title": "StackSpirit"}
        ]),
        "{dashboard}"
    );
    assert!(
        dashboard["inputSchema"].get("required").is_none(),
        "fleet_dashboard must launch with {{}}: {dashboard}"
    );
    let ui_state = tool_list
        .iter()
        .find(|tool| tool["name"] == "fleet_ui_state")
        .expect("fleet_ui_state tool");
    assert_eq!(ui_state["_meta"], json!({"ui": {"visibility": ["app"]}}), "{ui_state}");
    let tools = tool_list
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    for name in [
        "fleet_status",
        "fleet_dashboard",
        "fleet_ui_state",
        "fleet_queue",
        "inbox_list",
        "capacity_report",
        "session_tail",
        "inbox_answer",
        "job_add",
        "job_pause",
        "job_retry",
        "capacity_set",
        "tunnel_open",
        "tunnel_close",
        "secret_request",
        "session_handoff",
        "session_resume",
        "session_context",
        "session_append",
        "session_compact",
        "brain_recall",
        "brain_retain",
        "brain_reflect",
        "session_release",
        "orchestrator_move",
        "workspace_list",
        "workspace_read",
        "workspace_grep",
        "workspace_git_status",
        "workspace_git_diff",
        "harness_capabilities",
    ] {
        assert!(tools.contains(&name), "missing tool {name}: {tools:?}");
    }
    assert_eq!(tools.len(), 31, "the tool list changed: {tools:?}");
    for name in ["session_context", "session_append"] {
        let tool = tool_list.iter().find(|tool| tool["name"] == name).expect("bridge tool");
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["description"].as_str().is_some_and(|text| !text.is_empty()));
    }
    let append = tool_list
        .iter()
        .find(|tool| tool["name"] == "session_append")
        .expect("append");
    assert_eq!(append["inputSchema"]["required"], json!(["idempotency_key"]));
}

#[test]
fn stackspirit_mcp_serves_identity_tools_and_backend() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
        request(2, "tools/list", json!({})),
        request(3, "server/discover", json!({})),
        tool_call(4, "fleet_status", json!({})),
    );
    let (code, stdout, stderr) = run_mcp_as("stackspirit", &env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let call = response(&values, 4);
    assert!(call.get("error").is_none(), "{call}");
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    let values = &values;
    assert_eq!(response(values, 1)["result"]["serverInfo"]["name"], "stackspirit");
    assert_eq!(response(values, 3)["result"]["serverInfo"]["name"], "stackspirit");
    assert_eq!(response(values, 1)["result"]["serverInfo"]["title"], "StackSpirit");
    assert_eq!(
        response(values, 1)["result"]["serverInfo"]["description"],
        "StackSpirit: a local supervisor for AI coding agents"
    );
    assert_eq!(
        response(values, 1)["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    let tools: Vec<&str> = response(values, 2)["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let mut expected = vec![
        "fleet_status",
        "fleet_dashboard",
        "fleet_ui_state",
        "fleet_queue",
        "inbox_list",
        "capacity_report",
        "session_tail",
        "inbox_answer",
        "job_add",
        "job_pause",
        "job_retry",
        "capacity_set",
        "tunnel_open",
        "tunnel_close",
        "secret_request",
        "session_handoff",
        "session_resume",
        "session_context",
        "session_append",
        "session_compact",
        "brain_recall",
        "brain_retain",
        "brain_reflect",
        "session_release",
        "orchestrator_move",
        "workspace_list",
        "workspace_read",
        "workspace_grep",
        "workspace_git_status",
        "workspace_git_diff",
        "harness_capabilities",
    ];
    let mut actual = tools.clone();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected, "the frozen tool names changed");
}

#[test]
fn mcp_server_discover_answered() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let input = format!("{}\n", request(1, "server/discover", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let discover = response(&values, 1);
    assert!(discover.get("error").is_none(), "{discover}");
    assert_eq!(discover["result"]["serverInfo"]["name"], "stackspirit");
}

#[test]
fn mcp_read_tools_return_snapshot_data() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    env.insert_job("job-a", "first mcp job", JobKind::Build, &[]);

    let input = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        tool_call(1, "fleet_status", json!({})),
        tool_call(2, "fleet_queue", json!({})),
        tool_call(3, "inbox_list", json!({})),
        tool_call(4, "capacity_report", json!({})),
        tool_call(5, "session_tail", json!({"session": session})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);

    let status = tool_text(response(&values, 1));
    assert_eq!(status["source"], "local");
    assert_eq!(
        status["snapshot"]["projects"][0]["name"],
        env.config.project.name.as_str()
    );

    let queue = tool_text(response(&values, 2));
    assert!(
        queue
            .as_array()
            .expect("queue array")
            .iter()
            .any(|row| row["job"] == "job-a"),
        "{queue}"
    );

    let inbox = tool_text(response(&values, 3));
    assert_eq!(inbox.as_array().map(Vec::len), Some(0), "{inbox}");

    let capacity = tool_text(response(&values, 4));
    assert!(capacity["target"]["target_workers"].is_number(), "{capacity}");
    assert!(capacity["brakes"].is_object(), "{capacity}");

    let tail = tool_text(response(&values, 5));
    assert!(
        tail.as_array().is_some_and(|events| !events.is_empty()),
        "session tail must contain session.created: {tail}"
    );
}

#[test]
fn mcp_fleet_dashboard_returns_markdown_and_ascii_gauges() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let running = env.insert_job("job-run", "running mcp job", JobKind::Build, &[]);
    env.set_job_state(&running, JobState::Running);
    let ready = env.insert_job("job-ready", "ready mcp job", JobKind::Build, &[]);
    env.set_job_state(&ready, JobState::Ready);
    let parked = env.insert_job("job-parked", "parked mcp job", JobKind::Fix, &[]);
    env.set_job_state(&parked, JobState::Parked);
    let (code, _, stderr) = env.run(&[
        "capacity",
        "set",
        "--target",
        "3",
        "--override",
        "--reason",
        "dashboard test",
    ]);
    assert_eq!(code, 0, "{stderr}");
    let store = env.store();
    let now = store.clock().now();
    store
        .insert_inbox(&InboxItem {
            id: InboxId::new(),
            project: None,
            job_id: None,
            kind: InboxKind::Question,
            title: "dashboard inbox question".to_owned(),
            body: String::new(),
            options: Vec::new(),
            state: InboxState::Open,
            answer: None,
            answered_by: None,
            created_at: now,
            answered_at: None,
        })
        .expect("node inbox item");

    let input = format!("{}\n", tool_call(1, "fleet_dashboard", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(result["result"]["content"][0]["type"], "text", "{result}");
    let text = result["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("dashboard text missing: {result}"));
    assert!(text.starts_with("# StackSpirit fleet"), "{text}");
    assert!(text.contains("1/3 busy"), "worker slots missing: {text}");
    assert!(text.contains("fixed target"), "target mode missing: {text}");
    assert!(
        text.contains("| test | active | 1 | 1 | 1 |"),
        "per-project counts missing: {text}"
    );
    assert!(text.contains("inbox       1 open"), "inbox count missing: {text}");
    for gauge in ["[###-------]", "[----------]"] {
        assert!(text.contains(gauge), "ASCII gauge {gauge} missing: {text}");
    }
    assert!(
        text.contains("cpu") && text.contains("ram") && text.contains("disk"),
        "host gauges missing: {text}"
    );
    let structured = &result["result"]["structuredContent"];
    assert_eq!(structured["mode"], "session", "{structured}");
    assert!(structured["project_scope"].is_null(), "{structured}");
    for key in ["snapshot", "capacity", "queue", "inbox"] {
        assert!(
            !structured[key].is_null(),
            "structuredContent.{key} missing: {structured}"
        );
    }
    assert_eq!(structured["inbox"].as_array().map(Vec::len), Some(1), "{structured}");
    assert!(
        structured["queue"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["job"] == "job-ready")),
        "live queue missing the ready job: {structured}"
    );
    assert!(
        !structured.to_string().contains("token"),
        "structuredContent must stay secret-free: {structured}"
    );

    let input = format!("{}\n", tool_call(1, "fleet_ui_state", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let state = response(&values, 1);
    assert_eq!(state["result"]["isError"], false, "{state}");
    assert_eq!(state["result"]["structuredContent"]["mode"], "session", "{state}");
    let jobs = |value: &Value| -> Vec<(String, String)> {
        value["queue"]
            .as_array()
            .expect("queue rows")
            .iter()
            .map(|row| (row["job"].to_string(), row["state"].to_string()))
            .collect()
    };
    assert_eq!(
        jobs(&state["result"]["structuredContent"]),
        jobs(structured),
        "fleet_ui_state and fleet_dashboard must share one payload: {state}"
    );
}

#[test]
fn mcp_fleet_status_resource_lists_reads_and_escapes() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");

    // Build a real snapshot, then make one dynamic string hostile and keep it fresh. The
    // supervisor version is a dynamic field the HTML widget renders.
    let (code, stdout, stderr) = env.run(&["--json", "fleet", "status", "--refresh"]);
    assert_eq!(code, 0, "{stderr}");
    let mut status: Value = serde_json::from_str(&stdout).expect("fleet status JSON");
    status["snapshot"]["generated_at"] = json!(Timestamp::now().as_rfc3339());
    status["snapshot"]["supervisor"]["running"] = json!(true);
    status["snapshot"]["supervisor"]["started_at"] =
        json!(Timestamp::now().minus(Duration::from_secs(3_725)).as_rfc3339());
    status["snapshot"]["supervisor"]["version"] = json!("<script>alert('mcp-xss')</script>");
    std::fs::write(
        env.home_path().join("snapshot.json"),
        serde_json::to_string_pretty(&status["snapshot"]).expect("snapshot JSON"),
    )
    .expect("write crafted snapshot");

    let input = format!(
        "{}\n{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
        request(2, "resources/list", json!({})),
        request(3, "resources/read", json!({"uri": "ui://stackspirit/fleet-status"})),
        request(4, "resources/read", json!({"uri": "ui://stackspirit/unknown"})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);

    let init = response(&values, 1);
    assert_eq!(
        init["result"]["capabilities"]["resources"]["subscribe"], false,
        "{init}"
    );
    assert_eq!(
        init["result"]["capabilities"]["resources"]["listChanged"], false,
        "{init}"
    );

    let listed = response(&values, 2)["result"]["resources"]
        .as_array()
        .unwrap_or_else(|| panic!("resources array missing: {}", response(&values, 2)));
    let resource = listed
        .iter()
        .find(|resource| resource["uri"] == "ui://stackspirit/fleet-status")
        .unwrap_or_else(|| panic!("fleet status resource missing: {listed:?}"));
    assert_eq!(resource["mimeType"], "text/html;profile=mcp-app");
    assert!(
        resource["description"]
            .as_str()
            .is_some_and(|description| description.contains("Zero-secret")),
        "{resource}"
    );

    let contents = response(&values, 3)["result"]["contents"]
        .as_array()
        .unwrap_or_else(|| panic!("contents array missing: {}", response(&values, 3)));
    assert_eq!(contents.len(), 1, "{contents:?}");
    let content = &contents[0];
    assert_eq!(content["uri"], "ui://stackspirit/fleet-status");
    assert_eq!(content["mimeType"], "text/html;profile=mcp-app");
    let html = content["text"]
        .as_str()
        .unwrap_or_else(|| panic!("html missing: {content}"));
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert_app_html_contract(html);
    if !is_app_bundle(html) {
        for color in ["#F5F7F0", "#1E5B36", "#43A85A", "#0D120F"] {
            assert!(html.contains(color), "Meadow color {color} missing from the widget");
        }
        for section in ["VPS", "Workers", "Active jobs", "Capacity", "Projects", "Inbox"] {
            assert!(html.contains(section), "widget section {section} missing");
        }
        assert!(
            html.contains("&lt;script&gt;alert(&#39;mcp-xss&#39;)&lt;/script&gt;"),
            "a dynamic field was not HTML-escaped: {html}"
        );
        assert!(
            !html.contains("<script>alert"),
            "a raw script tag reached the widget: {html}"
        );
        assert!(
            !html.contains("ui://stackspirit/unknown"),
            "the unknown URI must not be echoed into the widget"
        );
    }

    let missing = response(&values, 4);
    assert_eq!(missing["error"]["code"], -32002, "{missing}");
    assert!(
        missing["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("resource not found")),
        "{missing}"
    );
}

#[test]
fn mcp_write_tool_checks_lease_and_records_actor() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "capacity_set",
            json!({"target": 2, "mode": "fixed", "override": true, "reason": "test target"}),
        )
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let target = tool_text(result);
    assert_eq!(target["target_workers"], 2, "{target}");
    assert_eq!(
        target["set_by"],
        format!("session:{session}/surface:surf-test"),
        "{target}"
    );

    let store = env.store();
    let rows = store.ledger_since(&LedgerFilter::default()).expect("ledger rows");
    let row = rows
        .iter()
        .find(|entry| entry.summary == "mcp set capacity target 2")
        .unwrap_or_else(|| panic!("no MCP ledger row in {rows:?}"));
    assert_eq!(
        row.detail["actor"],
        format!("session:{session}/surface:surf-test"),
        "{}",
        row.detail
    );
    assert_eq!(row.detail["tool"], "capacity_set");
}

#[test]
fn mcp_old_app_write_gets_read_only_notice() {
    let env = TestEnv::new();
    let session = create_session(&env);
    take_lease(&env, &session, &lease_token("phone"), "phone");
    let token = token_file(&env, &lease_token("laptop-stale"));
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "capacity_set",
            json!({"target": 2, "mode": "fixed", "override": true}),
        )
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "old-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    let text = result["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Taken over by phone"), "{text}");
    assert!(text.contains("read-only"), "{text}");
    assert!(text.contains("follow mode"), "{text}");
    assert!(
        env.store().latest_capacity_target().expect("target query").is_none(),
        "a refused write must not change the target"
    );
}

#[test]
fn mcp_job_tools_add_pause_and_retry() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let input = format!(
        "{}\n{}\n{}\n",
        tool_call(
            1,
            "job_add",
            json!({
                "id": "job-mcp",
                "title": "job added over MCP",
                "kind": "build",
                "role": "worker",
                "owns": ["src/**"],
                "brief_text": "# job-mcp\n\nDo the work.\n"
            }),
        ),
        tool_call(2, "job_pause", json!({"job": "job-mcp", "reason": "owner test"})),
        tool_call(3, "job_retry", json!({"job": "job-mcp"})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);

    let added = tool_text(response(&values, 1));
    assert_eq!(added["id"], "job-mcp");
    assert_eq!(added["state"], "pending");
    assert!(
        env.project_path().join(".stackspirit/jobs/job-mcp/brief.md").is_file(),
        "job_add must write the brief"
    );

    let paused = tool_text(response(&values, 2));
    assert_eq!(paused["state"], "parked", "{paused}");
    let retried = tool_text(response(&values, 3));
    assert_eq!(retried["state"], "ready", "{retried}");
}

#[test]
fn mcp_job_add_from_a_global_session_with_explicit_project_records_cleanly() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let id = SessionId::parse(&session).expect("session id");
    let mut row = env.store().require_session(&id).expect("row");
    row.project = None;
    env.store().upsert_session(&row).expect("make the session global");
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let project = project_name(&env);
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "job_add",
            json!({
                "id": "job-global",
                "project": project,
                "title": "job added from a global session",
                "kind": "build",
                "role": "worker",
                "owns": ["src/**"],
                "brief_text": "# job-global\n\nDo the work.\n"
            }),
        ),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let added = tool_text(response(&values, 1));
    assert_eq!(added["id"], "job-global", "{added}");
    assert!(
        env.project_path()
            .join(".stackspirit/jobs/job-global/brief.md")
            .is_file(),
        "job_add must write the brief"
    );
    let project_store = Store::open_with_project(
        &NodePaths::new(env.home_path()),
        &stackspirit_protocol::ProjectName::parse(&project).expect("project"),
    )
    .expect("project store");
    let rows = project_store.ledger_since(&LedgerFilter::default()).expect("ledger");
    assert!(
        rows.iter().any(|row| row.summary == "mcp added job job-global"),
        "job_add must record its ledger row"
    );
}

#[test]
fn mcp_session_resume_returns_context_and_keeps_token_private() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let input = format!("{}\n", tool_call(1, "session_resume", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let context = tool_text(result);
    assert_eq!(context["session"]["id"], session);
    assert_eq!(context["lease"]["holder"], "laptop");
    assert!(context["context"]["turns"].is_array(), "{context}");
    assert!(
        context.get("tail").is_none() && context.get("capsule").is_none(),
        "{context}"
    );
    let text = result["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(!text.contains(&right), "resume must not return the lease token: {text}");
}

#[test]
fn mcp_session_resume_returns_a_bounded_context_with_a_turns_limit() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    // A capsule must not change the cap: the context stays bounded with one present.
    insert_resume_capsule(&env, &session, 1);
    let big = "x".repeat(15_000);
    let mut input = String::new();
    for n in 0..40 {
        input.push_str(&format!(
            "{}\n",
            tool_call(
                n + 1,
                "session_append",
                json!({"role": "user", "text": format!("{big} {n}"), "idempotency_key": format!("big-{n}")}),
            )
        ));
    }
    input.push_str(&format!("{}\n", tool_call(100, "session_resume", json!({}))));
    input.push_str(&format!("{}\n", tool_call(101, "session_resume", json!({"turns": 2}))));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    for id in [100, 101] {
        let reply = response(&values, id);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.len() <= 96 * 1024, "resume is not bounded: {} bytes", text.len());
    }
    let limited = tool_text(response(&values, 101));
    assert!(
        limited["context"]["turns"]
            .as_array()
            .is_some_and(|turns| turns.len() <= 2),
        "{limited}"
    );
    assert_eq!(limited["context"]["truncated"], true, "{limited}");
}

#[test]
fn mcp_secret_request_never_returns_value() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let input = format!(
        "{}\n",
        tool_call(1, "secret_request", json!({"name": "DEEPSEEK_API_KEY"}))
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let request = tool_text(result);
    assert_eq!(request["name"], "DEEPSEEK_API_KEY");
    assert!(
        request["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("http://127.0.0.1:")),
        "{request}"
    );
    assert_eq!(request["single_use"], true);
    assert!(request.get("value").is_none(), "{request}");
    let text = result["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(!text.contains("sk-"), "{text}");
}

#[test]
fn mcp_unknown_method_is_jsonrpc_error() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let input = format!("{}\n", request(9, "does/not/exist", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let response = response(&values, 9);
    assert_eq!(response["error"]["code"], -32601, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("does/not/exist")),
        "{response}"
    );
}

#[test]
fn mcp_works_over_scripted_stdio_client() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    let token = token_file(&env, &right);
    take_lease(&env, &session, &right, "laptop");
    let input = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        request(2, "tools/list", json!({})),
        request(3, "ping", json!({})),
        tool_call(4, "fleet_status", json!({})),
        request(5, "missing/method", json!({})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    assert_eq!(
        values
            .iter()
            .map(|value| value["id"].as_u64().unwrap_or(0))
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5],
        "one response per request, none for the notification: {values:?}"
    );
    assert_eq!(response(&values, 3)["result"], json!({}));
    assert_eq!(response(&values, 5)["error"]["code"], -32601);
    let status = tool_text(response(&values, 4));
    assert_eq!(status["snapshot"]["home"], "local");
    assert!(
        status["fetched_at"]
            .as_str()
            .is_some_and(|text| Timestamp::parse(text).is_ok()),
        "{status}"
    );
}

#[test]
fn mcp_session_resume_takeover_replaces_live_lease_and_token() {
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    let phone_token = lease_token("phone");
    take_lease(&env, &session, &phone_token, "phone");
    let token = token_file(&env, &phone_token);

    let input = format!("{}\n", tool_call(1, "session_resume", json!({"takeover": true})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "new-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let context = tool_text(result);
    assert_eq!(context["lease"]["holder"], "mcp", "{context}");
    assert_eq!(context["lease"]["kind"], "mcp", "{context}");

    let new_token = std::fs::read_to_string(&token)
        .expect("updated token file")
        .trim()
        .to_owned();
    assert_eq!(new_token.len(), 52, "new lease token length");
    assert_ne!(new_token, phone_token, "takeover must rotate the token");

    // The old surface is cut off immediately.
    let old = env.home_path().join("old.token");
    std::fs::write(&old, format!("{phone_token}\n")).expect("old token file");
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "capacity_set",
            json!({"target": 2, "mode": "fixed", "override": true}),
        )
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "old-surface", &old, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let refused = response(&values, 1);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Taken over by mcp"), "{text}");

    // The new surface can write with the token the takeover wrote.
    let (code, stdout, stderr) = run_mcp(&env, &session, "new-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let accepted = response(&values, 1);
    assert_eq!(accepted["result"]["isError"], false, "{accepted}");
}

#[test]
fn mcp_control_takeover_is_refused_without_touching_token() {
    let control = ControlEnv::new(false);
    let before = std::fs::read_to_string(&control.token).expect("token before");
    let input = format!("{}\n", tool_call(1, "session_resume", json!({"takeover": true})));
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    let text = result["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("takeover must run on the home"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&control.token).expect("token after"),
        before,
        "a refused control takeover must not change the token file"
    );
    assert!(control.ssh_args().is_empty(), "no ssh call before the refusal");
}

#[test]
fn mcp_control_secret_request_routes_and_returns_local_url() {
    let control = ControlEnv::new(false);
    let input = format!(
        "{}\n",
        tool_call(1, "secret_request", json!({"name": "DEEPSEEK_API_KEY"}))
    );
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let request = tool_text(result);
    assert_eq!(request["name"], "DEEPSEEK_API_KEY");
    assert!(
        request["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("http://127.0.0.1:") && url.contains("/s/faketoken")),
        "{request}"
    );
    assert_eq!(request["single_use"], true);
    assert_eq!(request["expires_at"], "2099-01-01T00:00:00.000Z");
    assert!(
        control.ssh_stdin().contains("\"secret_request\""),
        "the home must receive the lease-checked secret request: {}",
        control.ssh_stdin()
    );

    let tunnels = control.tunnels();
    assert_eq!(tunnels.len(), 1, "{tunnels:?}");
    assert_eq!(tunnels[0]["name"], "secret-DEEPSEEK_API_KEY");
    assert_eq!(tunnels[0]["remote_port"], 45555);

    let input = format!(
        "{}\n",
        tool_call(1, "tunnel_close", json!({"name": "secret-DEEPSEEK_API_KEY"}))
    );
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(tool_text(result)["closed"], true);
    assert!(control.tunnels().is_empty(), "the tunnel record must be removed");
}

#[test]
fn mcp_control_tunnel_write_checks_the_lease() {
    let control = ControlEnv::new(true);
    let input = format!(
        "{}\n",
        tool_call(1, "tunnel_open", json!({"name": "web", "remote_port": 8080}))
    );
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    let text = result["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Taken over by phone"), "{text}");
    assert!(text.contains("read-only"), "{text}");
    assert!(control.tunnels().is_empty(), "a refused write must not open a tunnel");
}

#[test]
fn mcp_control_tunnel_open_and_close_record_actor() {
    let control = ControlEnv::new(false);
    let input = format!(
        "{}\n",
        tool_call(1, "tunnel_open", json!({"name": "web", "remote_port": 8080}))
    );
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    let tunnel = tool_text(result);
    assert_eq!(tunnel["name"], "web");
    assert_eq!(tunnel["remote_port"], 8080);
    assert!(tunnel["local_port"].as_u64().is_some_and(|port| port > 0), "{tunnel}");
    assert!(
        control.ssh_stdin().contains("\"_mcp_audit\"") && control.ssh_stdin().contains("\"tunnel_open\""),
        "the home must receive the lease-checked actor audit: {}",
        control.ssh_stdin()
    );
    assert_eq!(control.tunnels().len(), 1);

    let input = format!("{}\n", tool_call(1, "tunnel_close", json!({"name": "web"})));
    let (code, stdout, stderr) = control.mcp(&input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(tool_text(result)["closed"], true);
    assert!(control.tunnels().is_empty());
    assert!(
        control.ssh_stdin().contains("\"tunnel_close\""),
        "the close audit must name tunnel_close: {}",
        control.ssh_stdin()
    );
}

#[test]
fn mcp_proxy_serves_initialize_list_and_ping_without_a_home() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let input = format!(
        "{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}})
        ),
        request(2, "ping", json!({})),
        request(3, "tools/list", json!({})),
    );
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "the proxy writes errors to stdout: {stderr}");
    let values = responses(&stdout);
    let init = response(&values, 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "stackspirit");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        init["result"]["capabilities"]["resources"],
        json!({"listChanged": false, "subscribe": false}),
        "the proxy serves the fleet-status resource locally: {init}"
    );
    assert_eq!(response(&values, 2)["result"], json!({}));
    let tool_list = response(&values, 3)["result"]["tools"].as_array().expect("tools array");
    let tools = tool_list
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert!(tools.contains(&"fleet_status"), "read tools: {tools:?}");
    assert!(tools.contains(&"session_tail"), "read tools: {tools:?}");
    assert!(tools.contains(&"fleet_dashboard"), "proxy dashboard: {tools:?}");
    assert!(tools.contains(&"fleet_ui_state"), "proxy app refresh: {tools:?}");
    for name in [
        "tunnel_open",
        "tunnel_close",
        "secret_request",
        "node_enroll",
        "node_revoke",
        "surface_pair",
        "offload_policy_set",
    ] {
        assert!(!tools.contains(&name), "the proxy must not advertise {name}: {tools:?}");
    }
    assert!(
        std::fs::read_dir(home.path()).expect("home entries").next().is_none(),
        "the proxy must not create a home store"
    );
}

#[test]
fn mcp_proxy_forwards_a_tool_call_and_returns_the_result() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let session = SessionId::new();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let listener = bind_fake_agent_socket(&socket);
    let expected_session = session.to_string();
    let (handle, hits) = serve_one_call(listener, move |request| {
        assert_eq!(request["kind"], "tool_call", "{request}");
        assert_eq!(request["surface"], PROXY_SURFACE, "{request}");
        assert_eq!(request["session"], expected_session, "{request}");
        assert_eq!(request["tool"], "fleet_status", "{request}");
        assert_eq!(request["arguments"], json!({"project": "demo"}), "{request}");
        let request_id = request["request_id"].as_str().expect("request id");
        json!({
            "kind": "tool_result",
            "request_id": request_id,
            "result": {
                "content": [{"type": "text", "text": "{\"project\":\"demo\"}"}],
                "isError": false,
            },
        })
    });
    let input = format!("{}\n", tool_call(1, "fleet_status", json!({"project": "demo"})));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    handle.join().expect("fake agent socket thread");
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(result["result"]["content"][0]["text"], "{\"project\":\"demo\"}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "the proxy must connect exactly once");
    assert!(
        !stdout.contains(&socket.display().to_string()),
        "the socket path must never be printed: {stdout}"
    );
}

#[test]
fn mcp_proxy_passes_a_lease_revoked_error_through() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let session = SessionId::new();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let listener = bind_fake_agent_socket(&socket);
    let (handle, hits) = serve_one_call(listener, |request| {
        let request_id = request["request_id"].as_str().expect("request id");
        json!({
            "kind": "tool_result",
            "request_id": request_id,
            "error": {
                "code": "lease_revoked",
                "message": "another surface holds the session lease",
                "retryable": true,
            },
        })
    });
    let input = format!(
        "{}\n",
        tool_call(1, "inbox_answer", json!({"id": "i-1", "answer": "yes"}))
    );
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    handle.join().expect("fake agent socket thread");
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    assert_eq!(result["result"]["code"], "lease_revoked", "{result}");
    assert_eq!(result["result"]["retryable"], true, "{result}");
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .expect("error text")
            .contains("lease_revoked"),
        "{result}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1, "a revoked write must not be retried");
}

#[test]
fn mcp_proxy_refuses_tunnel_and_secret_tools_without_touching_the_socket() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let listener = bind_fake_agent_socket(&socket);
    listener.set_nonblocking(true).expect("nonblocking listener");
    let refused = [
        ("tunnel_open", json!({"name": "web", "remote_port": 8080})),
        ("tunnel_close", json!({"name": "web"})),
        ("secret_request", json!({"name": "TOKEN"})),
        ("node_enroll", json!({})),
        ("node_revoke", json!({})),
        ("surface_pair", json!({})),
        ("offload_policy_set", json!({})),
    ];
    let input = refused
        .iter()
        .enumerate()
        .map(|(index, (name, arguments))| tool_call(index as u64 + 1, name, arguments.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &format!("{input}\n"));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let values = responses(&stdout);
    for (index, (name, _)) in refused.iter().enumerate() {
        let result = response(&values, index as u64 + 1);
        assert_eq!(result["result"]["isError"], true, "{name}: {result}");
        assert_eq!(result["result"]["code"], "refused", "{name}: {result}");
        assert_eq!(result["result"]["retryable"], false, "{name}: {result}");
        assert!(
            result["result"]["content"][0]["text"]
                .as_str()
                .expect("refusal text")
                .contains(name),
            "{name}: {result}"
        );
    }
    match listener.accept() {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        Ok(_) => panic!("a refused tool call touched the agent socket"),
        Err(error) => panic!("fake agent socket accept failed: {error}"),
    }
}

#[test]
fn mcp_proxy_returns_home_offline_when_the_socket_is_absent() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let session = SessionId::new();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let (code, stdout, stderr) = run_mcp_proxy(
        home.path(),
        &socket,
        PROXY_SURFACE,
        &format!("{}\n", tool_call(1, "fleet_status", json!({}))),
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    assert_eq!(result["result"]["code"], "home_offline", "{result}");
    assert_eq!(result["result"]["retryable"], true, "{result}");
    assert!(
        !stdout.contains(&socket.display().to_string()),
        "the socket path must never be printed: {stdout}"
    );
}

#[test]
fn mcp_proxy_never_prints_arguments_or_the_socket_path() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let marker = "proxy-argument-marker-4b1e";
    let arguments = json!({"project": marker});
    let input = format!("{}\n", tool_call(1, "fleet_status", arguments.clone()));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains(marker), "stdout printed an argument: {stdout}");
    assert!(!stderr.contains(marker), "stderr printed an argument: {stderr}");
    let root = home.path().display().to_string();
    assert!(!stdout.contains(&root), "stdout printed the state path: {stdout}");
    assert!(!stderr.contains(&root), "stderr printed the state path: {stderr}");

    let session = SessionId::new();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let listener = bind_fake_agent_socket(&socket);
    let response_marker = marker.to_owned();
    let (handle, hits) = serve_one_call(listener, move |_| {
        json!({
            "kind": "tool_result",
            "request_id": "not-the-id",
            "result": {"echo": response_marker},
        })
    });
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    handle.join().expect("fake agent socket thread");
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["code"], "invalid_response", "{result}");
    assert!(!stdout.contains(marker), "stdout printed a payload: {stdout}");
    assert!(!stderr.contains(marker), "stderr printed a payload: {stderr}");
    assert!(!stdout.contains(&root), "stdout printed the state path: {stdout}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

/// Pulls the `ownership: {json}` line out of a refusal text.
fn ownership_line(text: &str) -> Value {
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("ownership: "))
        .unwrap_or_else(|| panic!("no ownership line in {text:?}"));
    serde_json::from_str(line).expect("ownership JSON")
}

#[test]
fn mcp_read_tools_work_read_only_and_write_tools_refuse_after_takeover() {
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    let old_token = lease_token("laptop");
    take_lease(&env, &session, &old_token, "laptop");
    let token = token_file(&env, &old_token);
    // A desktop UI takes the session over; the MCP server still holds the old token.
    let ui_token = lease_token("ui");
    let store = env.store();
    let now = store.clock().now();
    let ui = SurfaceId("surf-ui".to_owned());
    store
        .upsert_surface(&Surface {
            id: ui.clone(),
            kind: SurfaceKind::DesktopUi,
            node: NodeName::parse("local").expect("node"),
            holder: "StackSpirit".to_owned(),
            app: Some("opencode".to_owned()),
            cwd: None,
            metadata: json!({}),
            created_at: now,
            last_seen_at: now,
        })
        .expect("ui surface");
    store
        .take_lease(&Lease {
            session_id: SessionId::parse(&session).expect("session id"),
            surface_id: Some(ui),
            surface_kind: SurfaceKind::DesktopUi,
            node: NodeName::parse("local").expect("node"),
            holder: "StackSpirit".to_owned(),
            token: ui_token,
            acquired_at: now,
            heartbeat_at: now,
        })
        .expect("ui takes over");
    drop(store);

    let input = format!(
        "{}\n{}\n{}\n",
        tool_call(1, "fleet_status", json!({})),
        tool_call(2, "session_tail", json!({"session": session, "limit": 3})),
        tool_call(
            3,
            "capacity_set",
            json!({"target": 2, "mode": "fixed", "override": true})
        ),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "old-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    assert_eq!(response(&values, 1)["result"]["isError"], false, "reads still work");
    assert_eq!(response(&values, 2)["result"]["isError"], false, "reads still work");
    let refused = response(&values, 3);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("Taken over by StackSpirit"), "{text}");
    let view = ownership_line(text);
    assert_eq!(view["is_owner"], false);
    assert_eq!(view["owner"]["kind"], "desktop_ui");
    assert_eq!(view["owner"]["holder"], "StackSpirit");
    assert_eq!(view["owner"]["label"], "StackSpirit · local");
    assert_eq!(view["owner"]["activity"], "idle");
    assert!(!text.contains(&lease_token("ui")), "the refusal must not carry a token");
    assert!(
        env.store().latest_capacity_target().expect("target query").is_none(),
        "a refused write must not change the target"
    );
}

#[test]
fn mcp_read_resume_works_after_takeover_without_takeover() {
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    take_lease(&env, &session, &lease_token("new-owner"), "phone");
    // The server's token file holds a token that no longer matches the lease.
    let token = token_file(&env, &lease_token("lost"));
    let input = format!("{}\n", tool_call(1, "session_resume", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "old-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(
        result["result"]["isError"], false,
        "a read-only resume is not refused: {result}"
    );
    let context = tool_text(result);
    assert_eq!(context["lease"]["holder"], "phone");
    assert_eq!(context["is_owner"], false);
    assert_eq!(context["owner"]["holder"], "phone");
    let rewritten = std::fs::read_to_string(&token).expect("token file");
    assert_eq!(
        rewritten.trim(),
        lease_token("lost"),
        "a read does not touch the token file"
    );
}

#[test]
fn mcp_session_resume_reports_structured_ownership_and_refusal() {
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    let mine = lease_token("mine");
    take_lease(&env, &session, &mine, "laptop");
    let token = token_file(&env, &mine);
    let input = format!("{}\n", tool_call(1, "session_resume", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let context = tool_text(response(&values, 1));
    assert_eq!(context["is_owner"], true, "{context}");
    assert_eq!(context["owner"]["kind"], "mcp");
    assert_eq!(context["owner"]["node"], "local");
    assert_eq!(context["owner"]["activity"], "idle");
    assert_eq!(context["owner"]["state"], "active");
    assert_eq!(context["owner"]["label"], "MCP · local");
    assert_eq!(context["lease"]["epoch"], 1);
    assert!(context["owner"].get("token").is_none() && context["owner"].get("token_hash").is_none());

    // Another surface now owns a running session: takeover needs the extra confirmation, and
    // the refusal tells the harness who owns it and that it is mid-turn.
    take_lease(&env, &session, &lease_token("other"), "phone");
    let id = SessionId::parse(&session).expect("session id");
    env.store()
        .set_session_state(&id, stackspirit_protocol::SessionState::Running, None)
        .expect("running");
    let input = format!("{}\n", tool_call(1, "session_resume", json!({"takeover": true})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let refused = response(&values, 1);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("active_turn_not_stoppable") || text.contains("cannot stop"),
        "{text}"
    );
    let view = ownership_line(text);
    assert_eq!(view["is_owner"], false);
    assert_eq!(view["owner"]["holder"], "phone");
    assert_eq!(view["owner"]["activity"], "working");

    // Even with stop_active the external surface is never taken over mid-turn.
    let input = format!(
        "{}\n",
        tool_call(1, "session_resume", json!({"takeover": true, "stop_active": true}))
    );
    let (_, stdout, _) = run_mcp(&env, &session, "surf-test", &token, &input);
    let values = responses(&stdout);
    assert_eq!(response(&values, 1)["result"]["isError"], true, "{stdout}");
    let owner = env
        .store()
        .ownership(&SessionId::parse(&session).expect("id"))
        .expect("owner");
    assert_eq!(owner.expect("record").lease.holder, "phone");
}

#[test]
fn mcp_session_resume_refuses_stop_active_when_the_turn_never_stops() {
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    let mine = lease_token("mine");
    take_lease(&env, &session, &mine, "laptop");
    let token = token_file(&env, &mine);
    take_lease_kind(
        &env,
        &session,
        &lease_token("oc"),
        "opencode",
        SurfaceKind::OpencodeDesktop,
    );
    let id = SessionId::parse(&session).expect("session id");
    env.store()
        .set_session_state(&id, stackspirit_protocol::SessionState::Running, None)
        .expect("running");

    let input = format!("{}\n", tool_call(1, "session_resume", json!({"takeover": true})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let refused = response(&responses(&stdout), 1).clone();
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("stop_active"), "{text}");

    let input = format!(
        "{}\n",
        tool_call(1, "session_resume", json!({"takeover": true, "stop_active": true}))
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    // Nothing here stops the turn (the session stays Running), so the bounded wait fails typed
    // and the lease is never taken.
    let failed = response(&responses(&stdout), 1).clone();
    assert_eq!(failed["result"]["isError"], true, "{failed}");
    let text = failed["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("active_turn_not_stopped"), "{text}");
    let owner = env.store().ownership(&id).expect("owner").expect("record");
    assert_eq!(owner.lease.holder, "opencode");
}

#[test]
fn mcp_session_resume_stop_active_aborts_and_waits_before_taking_the_lease() {
    use std::os::unix::process::CommandExt;
    let env = TestEnv::new();
    let session = create_idle_session(&env);
    let mine = lease_token("mine");
    take_lease(&env, &session, &mine, "laptop");
    let token = token_file(&env, &mine);
    take_lease_kind(
        &env,
        &session,
        &lease_token("oc"),
        "opencode",
        SurfaceKind::OpencodeDesktop,
    );
    let id = SessionId::parse(&session).expect("session id");
    let paths = NodePaths::new(env.home_path());
    let project = env
        .store()
        .require_session(&id)
        .expect("row")
        .project
        .unwrap_or_else(|| {
            stackspirit_protocol::ProjectName::parse(stackspirit_store::RESERVED_NODE_PROJECT).expect("name")
        });
    Store::create_project_db(&paths, &project).expect("project db");
    let project_store = Store::open_with_project(&paths, &project).expect("project store");
    env.store()
        .set_session_state(&id, stackspirit_protocol::SessionState::Running, None)
        .expect("running");
    let mut child = Command::new("sleep").arg("60").process_group(0).spawn().expect("sleep");
    let run_id = stackspirit_protocol::RunId::new();
    project_store
        .insert_run(&stackspirit_protocol::Run {
            id: run_id.clone(),
            job_id: None,
            session_id: Some(id.clone()),
            role: stackspirit_protocol::RunRole::Worker,
            purpose: stackspirit_protocol::RunPurpose::Continue,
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
        .expect("run");

    // The runner: it only idles the session after the abort signal killed its process, and records
    // whom the lease belonged to at that moment.
    let runner_paths = paths.clone();
    let runner_project = project.clone();
    let runner_id = id.clone();
    let runner = std::thread::spawn(move || {
        let status = child.wait().expect("aborted child exits");
        let global = Store::open(&runner_paths).expect("global");
        let holder_at_stop = global
            .ownership(&runner_id)
            .expect("ownership")
            .map(|record| record.lease.holder);
        std::thread::sleep(Duration::from_millis(300));
        let store = Store::open_with_project(&runner_paths, &runner_project).expect("project store");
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
            .expect("finish run");
        global
            .set_session_state(&runner_id, stackspirit_protocol::SessionState::Idle, None)
            .expect("idle");
        (status, holder_at_stop)
    });

    let input = format!(
        "{}\n",
        tool_call(1, "session_resume", json!({"takeover": true, "stop_active": true}))
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let context = tool_text(response(&responses(&stdout), 1));
    assert_eq!(context["is_owner"], true, "{context}");
    let (status, holder_at_stop) = runner.join().expect("runner");
    assert!(!status.success(), "the running turn was signalled to abort: {status:?}");
    assert_eq!(
        holder_at_stop.as_deref(),
        Some("opencode"),
        "the lease had not moved when the old turn stopped"
    );
    let now_owner = env.store().ownership(&id).expect("owner").expect("record");
    assert_eq!(now_owner.lease.holder, "mcp");
}

/// Runs a real `stackspirit mcp <args>` child against the temporary home with scripted stdin.
fn run_mcp_child(env: &TestEnv, args: &[&str], input: &str) -> (i32, String, String) {
    let mut child = Command::new(stackspirit_binary())
        .current_dir(env.project_path())
        .env("HOME", env.home_path())
        .env("TMUX_TMPDIR", env.home_path())
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("STACKSPIRIT_CONTROL_HOME")
        .arg("--home")
        .arg(env.home_path())
        .arg("--project")
        .arg(env.project_path())
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stackspirit mcp");
    if let Some(stdin) = child.stdin.as_mut() {
        stdin.write_all(input.as_bytes()).expect("write MCP stdin");
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("MCP child output");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn mcp_without_a_session_is_read_only() {
    let env = TestEnv::new();
    let input = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {}})
        ),
        request(2, "tools/list", json!({})),
        request(3, "ping", json!({})),
        request(4, "resources/list", json!({})),
        request(5, "resources/read", json!({"uri": "ui://stackspirit/fleet-status"})),
        tool_call(6, "fleet_dashboard", json!({})),
    );
    let (code, stdout, stderr) = run_mcp_child(&env, &[], &input);
    assert_eq!(
        code, 0,
        "the no-flag server must not exit with a missing-flag error: {stderr}"
    );
    let values = responses(&stdout);
    let init = response(&values, 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "stackspirit-engine");
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert!(
        init["result"]["capabilities"]["resources"].is_object(),
        "the read-only server must advertise resources: {init}"
    );
    assert!(response(&values, 3)["result"].is_object());
    let mut tools: Vec<&str> = response(&values, 2)["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    tools.sort_unstable();
    assert_eq!(
        tools,
        [
            "brain_recall",
            "capacity_report",
            "fleet_dashboard",
            "fleet_queue",
            "fleet_status",
            "fleet_ui_state",
            "harness_capabilities",
            "inbox_list",
            "session_context",
            "session_tail",
            "workspace_git_diff",
            "workspace_git_status",
            "workspace_grep",
            "workspace_list",
            "workspace_read",
        ]
    );
    let resources = response(&values, 4)["result"]["resources"]
        .as_array()
        .expect("resources array");
    assert!(
        resources
            .iter()
            .any(|resource| resource["uri"] == "ui://stackspirit/fleet-status"),
        "the read-only server must list the fleet resource: {resources:?}"
    );
    let contents = response(&values, 5)["result"]["contents"]
        .as_array()
        .expect("resource contents");
    assert!(
        contents[0]["text"]
            .as_str()
            .is_some_and(|html| html.starts_with("<!doctype html>")),
        "the read-only server must read the fleet widget: {contents:?}"
    );
    let dashboard = response(&values, 6);
    assert_eq!(dashboard["result"]["isError"], false, "{dashboard}");
    assert!(
        dashboard["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("# StackSpirit fleet")),
        "{dashboard}"
    );
    assert_eq!(
        dashboard["result"]["structuredContent"]["mode"], "read_only",
        "{dashboard}"
    );
}

#[test]
fn mcp_read_only_serves_fleet_ui_state_for_the_app() {
    let env = TestEnv::new();
    let input = format!("{}\n", tool_call(1, "fleet_ui_state", json!({})));
    let (code, stdout, stderr) = run_mcp_child(&env, &[], &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let state = response(&values, 1);
    assert_eq!(state["result"]["isError"], false, "{state}");
    let structured = &state["result"]["structuredContent"];
    assert_eq!(structured["mode"], "read_only", "{state}");
    for key in ["snapshot", "queue", "inbox", "project_scope", "capacity"] {
        assert!(
            structured.get(key).is_some(),
            "structuredContent.{key} missing: {state}"
        );
    }
}

#[test]
fn mcp_without_a_session_serves_reads() {
    let env = TestEnv::new();
    let session = create_session(&env);
    append_note_events(&env, &session, 2);
    let input = format!(
        "{}\n{}\n{}\n",
        tool_call(1, "fleet_status", json!({})),
        tool_call(2, "session_tail", json!({"session": session})),
        tool_call(3, "session_tail", json!({})),
    );
    let (code, stdout, stderr) = run_mcp_child(&env, &[], &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    assert_eq!(response(&values, 1)["result"]["isError"], false, "{values:?}");
    let tail = tool_text(response(&values, 2));
    assert!(tail.as_array().is_some_and(|events| events.len() >= 2), "{tail}");
    // No session is bound, so a tail without one is a tool error, not a guess.
    assert_eq!(response(&values, 3)["result"]["isError"], true);
}

#[test]
fn mcp_without_a_session_refuses_a_write() {
    let env = TestEnv::new();
    let before = env
        .store()
        .ledger_since(&LedgerFilter::default())
        .expect("ledger rows")
        .len();
    let input = format!(
        "{}\n{}\n{}\n",
        tool_call(
            1,
            "capacity_set",
            json!({"target": 3, "mode": "fixed", "override": true})
        ),
        tool_call(
            2,
            "job_add",
            json!({"id": "x1", "title": "t", "kind": "build", "role": "worker"})
        ),
        tool_call(3, "inbox_answer", json!({"id": "abc", "answer": "yes"})),
    );
    let (code, stdout, stderr) = run_mcp_child(&env, &[], &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    for id in 1..=3 {
        let reply = response(&values, id);
        assert_eq!(reply["error"]["code"], -32601, "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("--session"),
            "{reply}"
        );
        assert!(reply.get("result").is_none(), "{reply}");
    }
    let after = env
        .store()
        .ledger_since(&LedgerFilter::default())
        .expect("ledger rows")
        .len();
    assert_eq!(before, after, "a read-only server must not write the ledger");
    assert!(
        env.store().latest_capacity_target().expect("target query").is_none(),
        "no capacity target may be written"
    );
}

#[test]
fn mcp_partial_session_flags_are_an_error_not_a_read_only_fallback() {
    let env = TestEnv::new();
    let (code, stdout, stderr) = run_mcp_child(&env, &["--surface", "surf-test"], "");
    assert_ne!(code, 0, "partial group must fail: {stdout}");
    assert!(
        stderr.contains("--session") && stderr.contains("--token-file"),
        "{stderr}"
    );
    assert!(stdout.is_empty(), "{stdout}");
}

#[test]
fn mcp_session_context_returns_a_bounded_capsule_without_secrets() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let secret = format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000");
    let secret = secret.as_str();
    let input = format!(
        "{}\n{}\n{}\n",
        tool_call(
            1,
            "session_append",
            json!({"role": "user", "text": format!("my key is {secret}"), "idempotency_key": "k-1"}),
        ),
        tool_call(2, "session_context", json!({"turns": 5})),
        tool_call(3, "session_context", json!({"turns": 5000})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains(secret), "secret leaked: {stdout}");
    assert!(!stdout.contains(&right), "lease token leaked: {stdout}");
    let values = responses(&stdout);
    for id in [2, 3] {
        let reply = response(&values, id);
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_default();
        assert!(text.len() <= 64 * 1024, "capsule is not bounded: {} bytes", text.len());
        let capsule = tool_text(reply);
        assert!(capsule.is_object(), "{capsule}");
        assert!(
            capsule.as_object().is_some_and(|map| map.contains_key("telemetry")),
            "session_context must include telemetry: {capsule}"
        );
    }
}

#[test]
fn mcp_session_append_twice_with_the_same_key_appends_once() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let args =
        json!({"role": "note", "text": "decided to ship", "idempotency_key": "turn-7", "origin": "claude-desktop"});
    let input = format!(
        "{}\n{}\n",
        tool_call(1, "session_append", args.clone()),
        tool_call(2, "session_append", args),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let first = tool_text(response(&values, 1));
    let second = tool_text(response(&values, 2));
    assert_eq!(first["duplicate"], false, "{first}");
    assert_eq!(second["duplicate"], true, "{second}");
    assert_eq!(first["seq"], second["seq"]);
    let id = SessionId::parse(&session).expect("session id");
    let reader = SessionLog::open_read(&NodePaths::new(env.home_path()), &id).expect("log");
    let stored = reader
        .read_all()
        .expect("events")
        .into_iter()
        .filter(|event| {
            event
                .raw
                .as_ref()
                .and_then(|raw| raw.pointer("/bridge/idempotency_key"))
                .is_some_and(|key| key == "turn-7")
        })
        .count();
    assert_eq!(stored, 1, "the key must be stored once");
}

fn stored_with_key_prefix(env: &TestEnv, session: &str, prefix: &str) -> Vec<(String, String)> {
    let id = SessionId::parse(session).expect("session id");
    let reader = SessionLog::open_read(&NodePaths::new(env.home_path()), &id).expect("log");
    reader
        .read_all()
        .expect("events")
        .into_iter()
        .filter_map(|event| {
            let key = event
                .raw
                .as_ref()?
                .pointer("/bridge/idempotency_key")?
                .as_str()?
                .to_owned();
            key.starts_with(prefix).then(|| (key, format!("{:?}", event.body())))
        })
        .collect()
}

#[test]
fn mcp_session_append_turn_pair_is_idempotent() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let pair = json!({"user_text": "hi there", "assistant_text": "hello back", "idempotency_key": "ex-1"});
    let turns = json!({"turns": [{"role": "user", "text": "u2"}, {"role": "assistant", "text": "a2"}], "idempotency_key": "ex-2"});
    let mixed = json!({"text": "x", "user_text": "y", "idempotency_key": "ex-3"});
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        tool_call(1, "session_append", pair.clone()),
        tool_call(2, "session_append", pair),
        tool_call(3, "session_append", turns),
        tool_call(4, "session_append", mixed),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let first = tool_text(response(&values, 1));
    let second = tool_text(response(&values, 2));
    assert_eq!(first["duplicate"], false, "{first}");
    assert_eq!(first["entries"].as_array().expect("entries").len(), 2, "{first}");
    assert_eq!(second["duplicate"], true, "{second}");
    assert_eq!(first["seq"], second["seq"]);
    let third = tool_text(response(&values, 3));
    assert_eq!(third["duplicate"], false, "{third}");
    assert!(response(&values, 4).get("error").is_some() || response(&values, 4)["result"]["isError"] == true);
    let one = stored_with_key_prefix(&env, &session, "ex-1");
    assert_eq!(one.len(), 2, "{one:?}");
    assert!(
        one[0].1.contains("hi there") && one[1].1.contains("hello back"),
        "{one:?}"
    );
    assert_eq!(stored_with_key_prefix(&env, &session, "ex-2").len(), 2);
    assert!(stored_with_key_prefix(&env, &session, "ex-3").is_empty());
}

#[test]
fn mcp_session_compact_folds_older_turns_into_one_rolling_capsule() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let secret = format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000");
    let mut input = String::new();
    for index in 0..16 {
        let text = if index == 0 {
            format!("my key is {secret}")
        } else {
            format!("mcp turn {index}")
        };
        input.push_str(&tool_call(
            index + 1,
            "session_append",
            json!({"role": "user", "text": text, "idempotency_key": format!("k-{index}")}),
        ));
        input.push('\n');
    }
    input.push_str(&tool_call(100, "session_compact", json!({"keep_turns": 4})));
    input.push('\n');
    input.push_str(&tool_call(101, "session_compact", json!({"keep_turns": 4})));
    input.push('\n');
    input.push_str(&tool_call(102, "session_context", json!({"turns": 4})));
    input.push('\n');
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains(&secret), "secret leaked: {stdout}");
    let values = responses(&stdout);
    let first = response(&values, 100);
    assert_eq!(first["result"]["isError"], false, "{first}");
    let first = tool_text(first);
    assert_eq!(first["noop"], false, "{first}");
    assert_eq!(first["folded_turns"], 12, "{first}");
    assert_eq!(first["kept_turns"], 4, "{first}");
    let second = tool_text(response(&values, 101));
    assert_eq!(second["noop"], true, "{second}");
    assert_eq!(second["capsule_id"], first["capsule_id"]);
    let context = tool_text(response(&values, 102));
    assert_eq!(context["summary_of_earlier"]["source"], "capsule", "{context}");
    assert_eq!(context["turns_returned"], 4, "{context}");

    let id = SessionId::parse(&session).expect("session id");
    let store = env.store();
    let capsule = store.latest_capsule(&id).expect("capsule").expect("some");
    assert_eq!(serde_json::to_value(capsule.trigger).expect("trigger"), "compact");
    assert!(store.lifecycle_compacted_at(&id).expect("compacted_at").is_some());
    assert!(NodePaths::new(env.home_path()).log_path(&id).is_file(), "raw log kept");
}

#[test]
fn mcp_session_compact_refuses_a_stale_lease_and_a_foreign_session() {
    let env = TestEnv::new();
    let session = create_session(&env);
    take_lease(&env, &session, &lease_token("new-owner"), "phone");
    append_note_events(&env, &session, 10);
    // The server's token no longer matches the live lease.
    let token = token_file(&env, &lease_token("lost"));
    let input = format!("{}\n", tool_call(1, "session_compact", json!({"keep_turns": 2})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "old-surface", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let refused = response(&values, 1);
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let id = SessionId::parse(&session).expect("session id");
    assert!(env.store().latest_capsule(&id).expect("capsule").is_none());

    // The owner may only compact the bound session.
    let right = lease_token("right");
    let other = create_session(&env);
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let input = format!("{}\n", tool_call(1, "session_compact", json!({"session": other})));
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    assert_eq!(response(&values, 1)["result"]["isError"], true, "{stdout}");
}

#[test]
fn mcp_bridge_tools_refuse_without_a_bound_session() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    // A server bound to a session that does not exist refuses at start-up, before any tool
    // can run.
    let ghost = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    assert_ne!(ghost, session);
    let input = format!("{}\n", tool_call(1, "session_context", json!({})));
    let (code, stdout, stderr) = run_mcp(&env, ghost, "surf-test", &token, &input);
    assert_ne!(code, 0, "an unbound server must not serve: {stdout}");
    assert!(stderr.contains("not found"), "{stderr}");

    // The read-only server has no session at all: context needs one, append is not offered.
    let input = format!(
        "{}\n{}\n",
        tool_call(1, "session_context", json!({})),
        tool_call(2, "session_context", json!({"session": session})),
    );
    let (code, stdout, stderr) = run_mcp_child(&env, &[], &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let reply = response(&values, 1);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("refused:") && text.contains("bound session")),
        "{reply}"
    );
    assert_eq!(response(&values, 2)["result"]["isError"], false);
    // The read-only backend path also carries the DB telemetry field.
    let readonly = tool_text(response(&values, 2));
    assert!(
        readonly.as_object().is_some_and(|map| map.contains_key("telemetry")),
        "read-only session_context must include telemetry: {readonly}"
    );
    let input = format!(
        "{}\n",
        tool_call(
            1,
            "session_append",
            json!({"role": "note", "text": "x", "idempotency_key": "k"}),
        ),
    );
    let (_, stdout, _) = run_mcp_child(&env, &[], &input);
    assert!(response(&responses(&stdout), 1).get("error").is_some());
}

fn assert_continuity_surface(values: &[Value], session: Option<&str>) {
    let init = response(values, 1);
    let instructions = init["result"]["instructions"].as_str().expect("instructions");
    for needle in [
        "session_resume",
        "takeover: true",
        "session_context",
        "session_append",
        "idempotency_key",
        "Taken over by",
        "user_text",
        "assistant_text",
        "brain_retain",
        "brain_reflect",
        "park the session on Home",
        "orchestrator_move",
        "session_release",
    ] {
        assert!(
            instructions.contains(needle),
            "instructions miss {needle}: {instructions}"
        );
    }
    assert_eq!(init["result"]["capabilities"]["prompts"]["listChanged"], false);
    let list = response(values, 2)["result"]["prompts"].as_array().expect("prompts");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "session_takeover");
    let get = response(values, 3);
    let text = get["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("prompt text");
    assert!(
        text.contains("session_resume") && text.contains("idempotency_key"),
        "{text}"
    );
    if let Some(session) = session {
        assert!(text.contains(session), "prompt names the bound session: {text}");
    }
    let unknown = response(values, 4);
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let all = format!("{instructions}{text}").to_ascii_lowercase();
    assert!(!all.contains("lease_token") && !all.contains("api_key"), "{all}");
}

fn prompt_requests() -> String {
    format!(
        "{}\n{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
        request(2, "prompts/list", json!({})),
        request(3, "prompts/get", json!({"name": "session_takeover"})),
        request(4, "prompts/get", json!({"name": "nope"})),
    )
}

#[test]
fn mcp_full_server_serves_instructions_and_the_takeover_prompt() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &prompt_requests());
    assert_eq!(code, 0, "{stderr}");
    assert_continuity_surface(&responses(&stdout), Some(&session));
}

#[test]
fn mcp_proxy_serves_instructions_and_the_takeover_prompt() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let session = SessionId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &prompt_requests());
    assert_eq!(code, 0, "{stderr}");
    assert_continuity_surface(&responses(&stdout), Some("01ARZ3NDEKTSV4RRFFQ69G5FAW"));
}

/// Serves `count` sequential socket calls, answering each with `respond(tool, arguments)`.
fn serve_calls(
    listener: UnixListener,
    count: usize,
    respond: impl Fn(&str, &Value) -> Value + Send + 'static,
) -> std::thread::JoinHandle<Vec<Value>> {
    listener.set_nonblocking(true).expect("nonblocking listener");
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..count {
            let deadline = Instant::now() + Duration::from_secs(5);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "the proxy did not connect");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("fake agent socket accept failed: {error}"),
                }
            };
            stream.set_nonblocking(false).expect("blocking stream");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
            let mut line = String::new();
            reader.read_line(&mut line).expect("read socket request");
            let request: Value = serde_json::from_str(&line).expect("socket request JSON");
            let tool = request["tool"].as_str().expect("tool").to_owned();
            let result = respond(&tool, &request["arguments"]);
            let reply = json!({
                "kind": "tool_result",
                "request_id": request["request_id"],
                "result": {
                    "content": [{"type": "text", "text": result.to_string()}],
                    "isError": false,
                },
            });
            let mut bytes = serde_json::to_vec(&reply).expect("response JSON");
            bytes.push(b'\n');
            stream.write_all(&bytes).expect("write socket response");
            seen.push(request);
        }
        seen
    })
}

#[test]
fn mcp_proxy_serves_the_fleet_resource_locally_without_the_socket() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let listener = bind_fake_agent_socket(&socket);
    listener.set_nonblocking(true).expect("nonblocking listener");
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        request(1, "resources/list", json!({})),
        request(2, "resources/read", json!({"uri": "ui://stackspirit/fleet-status"})),
        request(3, "resources/read", json!({"uri": "ui://stackspirit/other"})),
        request(4, "resources/read", json!({})),
    );
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    assert_eq!(
        response(&values, 1)["result"]["resources"][0]["uri"],
        "ui://stackspirit/fleet-status"
    );
    let content = &response(&values, 2)["result"]["contents"][0];
    assert_eq!(content["mimeType"], "text/html;profile=mcp-app", "{content}");
    let html = content["text"].as_str().expect("shell html");
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert!(html.contains("fleet_ui_state"), "the shell must poll the app-only tool");
    assert_app_html_contract(html);
    assert_eq!(response(&values, 3)["error"]["code"], -32002);
    assert_eq!(response(&values, 4)["error"]["code"], -32602);
    match listener.accept() {
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        Ok(_) => panic!("serving the resource touched the agent socket"),
        Err(error) => panic!("fake agent socket accept failed: {error}"),
    }
}

/// True when `html` is the embedded interactive MCP App rather than the built-in fallback.
fn is_app_bundle(html: &str) -> bool {
    html.contains("type=\"module\"")
}

/// Contract every served widget meets, bundle or fallback: bounded, zero-secret, zero-CDN.
fn assert_app_html_contract(html: &str) {
    assert!(
        html.len() < 1024 * 1024,
        "MCP App HTML must be under 1 MiB: {} B",
        html.len()
    );
    assert!(html.starts_with("<!doctype html>") || html.starts_with("<!DOCTYPE html>"));
    assert!(
        !html.contains("src=\"http") && !html.contains("href=\"http") && !html.contains("src='http"),
        "external script/link/CDN URL in the MCP App"
    );
    assert!(!html.contains("@import url(http"), "remote CSS import in the MCP App");
    let lower = html.to_ascii_lowercase();
    for needle in ["bearer ", "-----begin", "api_key=", "sk-ant-", "ghp_"] {
        assert!(!lower.contains(needle), "secret-looking text {needle:?} in the MCP App");
    }
}

/// Runs a real `stackspirit` child with extra environment variables and scripted stdin.
fn run_stackspirit_env(env: &TestEnv, args: &[&str], vars: &[(&str, &Path)], input: &str) -> (i32, String, String) {
    let mut command = Command::new(stackspirit_binary());
    command
        .current_dir(env.project_path())
        .env("HOME", env.home_path())
        .env_remove("STACKSPIRIT_MCP_APP_HTML")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in vars {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn stackspirit");
    if let Some(stdin) = child.stdin.as_mut() {
        stdin.write_all(input.as_bytes()).expect("write stdin");
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("child output");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Reads the fleet-status resource text out of the first JSON-RPC response.
fn read_resource_text(stdout: &str) -> String {
    let values = responses(stdout);
    response(&values, 1)["result"]["contents"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("resource text missing: {stdout}"))
        .to_owned()
}

#[test]
fn mcp_app_html_override_is_served_in_proxy_and_read_only_modes() {
    let env = TestEnv::new();
    let dir = TempDir::new().expect("tempdir");
    let page = dir.path().join("app.html");
    std::fs::write(&page, "<!doctype html><html><body>override-marker</body></html>").expect("write override");
    let read = format!(
        "{}\n",
        request(1, "resources/read", json!({"uri": "ui://stackspirit/fleet-status"}))
    );
    let home = env.home_path().display().to_string();
    let project = env.project_path().display().to_string();
    let socket = dir.path().join("agent.sock");
    let socket_arg = socket.display().to_string();

    let proxy_args = [
        "--home",
        &home,
        "mcp",
        "--agent-socket",
        &socket_arg,
        "--surface",
        PROXY_SURFACE,
    ];
    let (code, stdout, stderr) = run_stackspirit_env(&env, &proxy_args, &[("STACKSPIRIT_MCP_APP_HTML", &page)], &read);
    assert_eq!(code, 0, "{stderr}");
    assert!(read_resource_text(&stdout).contains("override-marker"), "{stdout}");

    let ro_args = ["--home", &home, "--project", &project, "mcp"];
    let (code, stdout, stderr) = run_stackspirit_env(&env, &ro_args, &[("STACKSPIRIT_MCP_APP_HTML", &page)], &read);
    assert_eq!(code, 0, "{stderr}");
    assert!(read_resource_text(&stdout).contains("override-marker"), "{stdout}");
}

#[test]
fn mcp_app_html_override_missing_or_oversized_falls_back_safely() {
    let env = TestEnv::new();
    let dir = TempDir::new().expect("tempdir");
    let missing = dir.path().join("nope.html");
    let huge = dir.path().join("huge.html");
    let file = std::fs::File::create(&huge).expect("create huge");
    file.set_len(10 * 1024 * 1024 + 1).expect("size huge");
    let read = format!(
        "{}\n",
        request(1, "resources/read", json!({"uri": "ui://stackspirit/fleet-status"}))
    );
    let home = env.home_path().display().to_string();
    let socket_arg = dir.path().join("agent.sock").display().to_string();
    let proxy_args = [
        "--home",
        &home,
        "mcp",
        "--agent-socket",
        &socket_arg,
        "--surface",
        PROXY_SURFACE,
    ];
    for path in [&missing, &huge] {
        let (code, stdout, stderr) =
            run_stackspirit_env(&env, &proxy_args, &[("STACKSPIRIT_MCP_APP_HTML", path)], &read);
        assert_eq!(code, 0, "{stderr}");
        let html = read_resource_text(&stdout);
        assert!(
            html.contains("fleet_ui_state"),
            "fell back to the embedded or shell app"
        );
        assert_app_html_contract(&html);
    }
}

/// Real `FleetStatus`, capacity, queue and inbox documents from a temporary home.
fn live_documents(env: &TestEnv) -> (Value, Value, Value, Value) {
    let json_of = |args: &[&str]| {
        let (code, stdout, stderr) = env.run(args);
        assert_eq!(code, 0, "{stderr}");
        serde_json::from_str::<Value>(&stdout).expect("command JSON")
    };
    (
        json_of(&["--json", "fleet", "status", "--refresh"]),
        json_of(&["--json", "capacity", "report"]),
        json_of(&["--json", "fleet", "queue"]),
        json_of(&["--json", "fleet", "inbox"]),
    )
}

#[test]
fn mcp_proxy_composes_fleet_dashboard_and_ui_state_from_forwarded_reads() {
    let env = TestEnv::new();
    let ready = env.insert_job("job-ready", "ready proxy job", JobKind::Build, &[]);
    env.set_job_state(&ready, JobState::Ready);
    let (status, capacity, queue, inbox) = live_documents(&env);

    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    let session = SessionId::new();
    bind_surface_session(home.path(), PROXY_SURFACE, &session);
    let listener = bind_fake_agent_socket(&socket);
    let docs = (status, capacity, queue.clone(), inbox.clone());
    let handle = serve_calls(listener, 8, move |tool, _| match tool {
        "fleet_status" => docs.0.clone(),
        "capacity_report" => docs.1.clone(),
        "fleet_queue" => docs.2.clone(),
        "inbox_list" => docs.3.clone(),
        other => panic!("the proxy forwarded an unexpected tool {other}"),
    });
    let input = format!(
        "{}\n{}\n",
        tool_call(1, "fleet_dashboard", json!({})),
        tool_call(2, "fleet_ui_state", json!({"project": "test"})),
    );
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    let seen = handle.join().expect("fake agent thread");
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);

    let dashboard = response(&values, 1);
    assert_eq!(dashboard["result"]["isError"], false, "{dashboard}");
    assert!(
        dashboard["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("# StackSpirit fleet")),
        "{dashboard}"
    );
    let structured = &dashboard["result"]["structuredContent"];
    assert_eq!(structured["mode"], "proxy", "{structured}");
    assert!(structured["project_scope"].is_null(), "{structured}");
    assert_eq!(structured["queue"], queue, "{structured}");
    assert_eq!(structured["inbox"], inbox, "{structured}");
    assert!(structured["snapshot"]["snapshot"].is_object(), "{structured}");

    let state = response(&values, 2);
    assert_eq!(state["result"]["structuredContent"]["mode"], "proxy", "{state}");
    assert_eq!(state["result"]["structuredContent"]["project_scope"], "test", "{state}");
    let tools: Vec<&str> = seen.iter().filter_map(|call| call["tool"].as_str()).collect();
    assert_eq!(
        tools,
        [
            "fleet_status",
            "capacity_report",
            "fleet_queue",
            "inbox_list",
            "fleet_status",
            "capacity_report",
            "fleet_queue",
            "inbox_list"
        ]
    );
    assert_eq!(seen[4]["arguments"], json!({"project": "test"}), "{:?}", seen[4]);
    assert_eq!(seen[0]["arguments"], json!({}), "{:?}", seen[0]);
    assert!(
        !stdout.contains(&socket.display().to_string()),
        "the socket path must never be printed: {stdout}"
    );
}

#[test]
fn mcp_proxy_dashboard_reports_home_offline_when_the_socket_is_absent() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("missing.sock");
    let input = format!("{}\n", tool_call(1, "fleet_ui_state", json!({})));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    assert_eq!(result["result"]["code"], "home_offline", "{result}");
}

#[test]
fn mcp_initialize_echoes_a_client_identity_hint_without_trusting_it() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let token = token_file(&env, "unused");
    let input = format!(
        "{}\n{}\n{}\n",
        request(
            1,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "antigravity-ide", "version": "1"}})
        ),
        request(
            2,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "mystery"}})
        ),
        request(
            3,
            "initialize",
            json!({"protocolVersion": "2024-11-05", "capabilities": {}})
        ),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let hint = &response(&values, 1)["result"]["_meta"]["stackspirit/client"];
    assert_eq!(hint["client"], "antigravity");
    assert_eq!(hint["form_factor"], "ide");
    assert_eq!(hint["label"], "Antigravity IDE");
    assert!(
        response(&values, 2)["result"]["_meta"].is_null(),
        "unknown clients get no hint"
    );
    assert!(response(&values, 3)["result"]["_meta"].is_null());
}

#[test]
fn session_tail_without_a_local_home_routes_through_the_agent_socket() {
    let state = tempfile::tempdir().expect("agent state");
    let empty_home = tempfile::tempdir().expect("empty home");
    let socket = state.path().join("agent.sock");
    let session = SessionId::parse("01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap();
    bind_surface_session(state.path(), PROXY_SURFACE, &session);
    let listener = bind_fake_agent_socket(&socket);
    let handle = serve_calls(listener, 1, |tool, _| {
        assert_eq!(tool, "session_tail");
        json!([
            {"seq": 7, "type": "user.message", "payload": {"text": "old"}},
            {"seq": 8, "type": "user.message", "payload": {"text": "newer"}},
            {"seq": 9, "type": "user.message", "payload": {"text": "newest"}}
        ])
    });
    let args = vec![
        "stackspirit".to_owned(),
        "--json".to_owned(),
        "--home".to_owned(),
        empty_home.path().display().to_string(),
        "session".to_owned(),
        "tail".to_owned(),
        session.to_string(),
        "--limit".to_owned(),
        "2".to_owned(),
        "--agent-socket".to_owned(),
        socket.display().to_string(),
    ];
    let mut io = BufferIo::new("");
    let code = stackspirit_cli::run(args, &mut io);
    assert_eq!(code, 0, "{}", io.stderr());
    let lines: Vec<Value> = io
        .stdout()
        .lines()
        .map(|line| serde_json::from_str(line).expect("event line"))
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0]["seq"], 8);
    assert_eq!(lines[1]["seq"], 9);
    let seen = handle.join().expect("socket thread");
    assert_eq!(seen[0]["tool"], "session_tail");
    assert_eq!(seen[0]["surface"], PROXY_SURFACE);
    assert_eq!(seen[0]["session"], "01ARZ3NDEKTSV4RRFFQ69G5FAW");
    assert_eq!(seen[0]["arguments"]["limit"], 2);
}

/// Runs the no-flag read-only server (what a worker gets).
fn run_read_only(env: &TestEnv, input: &str) -> (i32, String, String) {
    let args = vec![
        "stackspirit".to_owned(),
        "--home".to_owned(),
        env.home_path().display().to_string(),
        "--project".to_owned(),
        env.project_path().display().to_string(),
        "mcp".to_owned(),
    ];
    let mut io = BufferIo::new(input);
    let code = stackspirit_cli::run(args, &mut io);
    (code, io.stdout(), io.stderr())
}

#[test]
fn brain_orchestrator_retains_and_recalls_redacted_and_workers_stay_read_only() {
    let env = TestEnv::new();
    let session = create_session(&env);
    let right = lease_token("right");
    take_lease(&env, &session, &right, "laptop");
    let token = token_file(&env, &right);
    let secret = format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000");
    let input = format!(
        "{}\n{}\n{}\n{}\n",
        tool_call(
            1,
            "brain_retain",
            json!({"content": format!("deploys use blue green. key {secret}"), "scope": "global", "kind": "decision"}),
        ),
        tool_call(
            2,
            "brain_recall",
            json!({"query": "blue green deploys", "scope": "global"})
        ),
        tool_call(3, "brain_reflect", json!({"scope": "global"})),
        tool_call(4, "session_context", json!({})),
    );
    let (code, stdout, stderr) = run_mcp(&env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains(&secret), "secret leaked: {stdout}");
    let values = responses(&stdout);
    for id in [1, 2, 3, 4] {
        assert_eq!(
            response(&values, id)["result"]["isError"],
            false,
            "{}",
            response(&values, id)
        );
    }
    let recall = tool_text(response(&values, 2));
    assert_eq!(recall["hindsight"], false, "fail-open without the sidecar: {recall}");
    assert!(
        recall["hits"].as_array().is_some_and(|hits| !hits.is_empty()),
        "{recall}"
    );
    let context = tool_text(response(&values, 4));
    assert!(
        context["brain"]["global"]["decisions"]
            .as_str()
            .unwrap_or_default()
            .contains("blue green"),
        "{context}"
    );

    // A worker (read-only server) can recall but never write.
    let worker = format!(
        "{}\n{}\n{}\n{}\n",
        request(1, "tools/list", json!({})),
        tool_call(2, "brain_recall", json!({"query": "blue green", "scope": "global"})),
        tool_call(3, "brain_retain", json!({"content": "pollute", "scope": "global"})),
        tool_call(4, "brain_reflect", json!({})),
    );
    let (code, stdout, stderr) = run_read_only(&env, &worker);
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let names: Vec<&str> = response(&values, 1)["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"brain_recall"), "{names:?}");
    assert!(
        !names.contains(&"brain_retain") && !names.contains(&"brain_reflect"),
        "{names:?}"
    );
    assert_eq!(
        response(&values, 2)["result"]["isError"],
        false,
        "{}",
        response(&values, 2)
    );
    for id in [3, 4] {
        assert!(
            response(&values, id).get("error").is_some(),
            "write must be refused: {}",
            response(&values, id)
        );
    }
    assert!(
        !stdout.contains("pollute\"") || stdout.contains("not available"),
        "{stdout}"
    );
}

/// Runs the real `stackspirit` binary as a child with a fully controlled tool environment:
/// `HOME` is `tool_home` and `PATH` is exactly `path_dirs`, so host-installed tools (for
/// example `~/.local/bin/hindsight-embed`) are never found.
fn run_hermetic(env: &TestEnv, tool_home: &Path, path_dirs: &[&Path], args: &[&str]) -> (i32, String, String) {
    let path = std::env::join_paths(path_dirs).expect("join PATH");
    let output = Command::new(stackspirit_binary())
        .arg("--home")
        .arg(env.home_path())
        .arg("--project")
        .arg(env.project_path())
        .args(args)
        .env_clear()
        .env("HOME", tool_home)
        .env("PATH", path)
        .output()
        .expect("spawn stackspirit");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn brain_cli_status_retain_recall_snapshot_work_without_hindsight() {
    let env = TestEnv::new();
    // An empty HOME and an empty PATH directory: no `hindsight-embed` anywhere.
    let tool_home = TempDir::new().expect("tool home");
    let empty_bin = TempDir::new().expect("empty bin");
    for args in [
        vec![
            "--json",
            "brain",
            "retain",
            "the build uses cargo nextest",
            "--kind",
            "fact",
        ],
        vec!["--json", "brain", "recall", "nextest"],
        vec!["--json", "brain", "snapshot"],
        vec!["--json", "brain", "status"],
    ] {
        let (code, stdout, stderr) = run_hermetic(&env, tool_home.path(), &[empty_bin.path()], &args);
        assert_eq!(code, 0, "{args:?}: {stderr}");
        let value: Value = serde_json::from_str(stdout.trim()).expect("json");
        match args[2] {
            "recall" => assert!(value["hits"].as_array().is_some_and(|hits| !hits.is_empty()), "{value}"),
            "snapshot" => assert!(
                value["memory"].as_str().unwrap_or_default().contains("nextest"),
                "{value}"
            ),
            "status" => assert_eq!(value["mode"], "fail_open_local", "{value}"),
            _ => assert_eq!(value["hindsight"], false, "{value}"),
        }
    }
}

#[test]
fn brain_cli_status_reports_hindsight_when_a_fake_binary_is_on_path() {
    let env = TestEnv::new();
    let tool_home = TempDir::new().expect("tool home");
    let bin = TempDir::new().expect("fake bin");
    let fake = bin.path().join("hindsight-embed");
    std::fs::write(&fake, "#!/bin/sh\necho 'hindsight-embed 9.9.9-fake'\n").expect("write fake");
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod fake");
    let (code, stdout, stderr) = run_hermetic(&env, tool_home.path(), &[bin.path()], &["--json", "brain", "status"]);
    assert_eq!(code, 0, "{stderr}");
    let value: Value = serde_json::from_str(stdout.trim()).expect("json");
    assert_eq!(value["mode"], "hindsight", "{value}");
    assert_eq!(value["hindsight"]["state"], "installed", "{value}");
}

// ---- read-only workspace tools -------------------------------------------------------

/// Calls workspace tools in one server run; returns the responses by id (1-based).
fn ws_calls(env: &TestEnv, calls: &[(&str, Value)]) -> Vec<Value> {
    let session = create_session(env);
    let token = token_file(env, "unused");
    let input: String = calls
        .iter()
        .enumerate()
        .map(|(index, (name, args))| format!("{}\n", tool_call(index as u64 + 1, name, args.clone())))
        .collect();
    let (code, stdout, stderr) = run_mcp(env, &session, "surf-test", &token, &input);
    assert_eq!(code, 0, "{stderr}");
    responses(&stdout)
}

fn ws_error(values: &[Value], id: u64) -> String {
    let value = response(values, id);
    assert_eq!(value["result"]["isError"], true, "expected a refusal: {value}");
    value["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn project_name(env: &TestEnv) -> String {
    env.config.project.name.to_string()
}

fn write_file(env: &TestEnv, rel: &str, text: &str) {
    let path = env.project_path().join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, text).expect("write file");
}

#[test]
fn workspace_tools_list_read_and_grep_a_project() {
    let env = TestEnv::new();
    let project = project_name(&env);
    write_file(&env, "src/lib.rs", "fn one() {}\nfn needle() {}\nfn three() {}\n");
    write_file(&env, "src/deep/mod.rs", "// Needle here\n");
    write_file(&env, "README.md", "hello\n");
    let values = ws_calls(
        &env,
        &[
            ("workspace_list", json!({"project": project, "glob": "src/**/*.rs"})),
            (
                "workspace_read",
                json!({"project": project, "path": "src/lib.rs", "start_line": 2, "max_lines": 1}),
            ),
            (
                "workspace_grep",
                json!({"project": project, "pattern": "needle", "ignore_case": true}),
            ),
        ],
    );
    let list = tool_text(response(&values, 1));
    let paths: Vec<&str> = list["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|e| e["path"].as_str())
        .collect();
    assert_eq!(paths, ["src/lib.rs", "src/deep/mod.rs"], "{list}");
    let read = tool_text(response(&values, 2));
    assert_eq!(read["text"], "fn needle() {}", "{read}");
    assert_eq!(read["start_line"], 2);
    assert_eq!(read["truncated"], true, "more lines follow the window: {read}");
    let grep = tool_text(response(&values, 3));
    assert_eq!(grep["matches"].as_array().expect("matches").len(), 2, "{grep}");
}

#[test]
fn workspace_tools_reject_traversal_and_escaping_symlinks() {
    let env = TestEnv::new();
    let project = project_name(&env);
    let outside = tempfile::tempdir().expect("outside dir");
    std::fs::write(outside.path().join("passwd"), "root:x\n").expect("outside file");
    std::os::unix::fs::symlink(outside.path().join("passwd"), env.project_path().join("link.txt")).expect("symlink");
    std::os::unix::fs::symlink(outside.path(), env.project_path().join("linkdir")).expect("dir symlink");
    write_file(&env, "ok.txt", "fine\n");
    let abs = outside.path().join("passwd").display().to_string();
    let values = ws_calls(
        &env,
        &[
            ("workspace_read", json!({"project": project, "path": "../etc/passwd"})),
            ("workspace_read", json!({"project": project, "path": "src/../../x"})),
            ("workspace_read", json!({"project": project, "path": abs})),
            ("workspace_read", json!({"project": project, "path": "link.txt"})),
            ("workspace_list", json!({"project": project, "path": "linkdir"})),
            ("workspace_list", json!({"project": project})),
            ("workspace_grep", json!({"project": project, "pattern": "root"})),
            ("workspace_git_diff", json!({"project": project, "path": ".."})),
        ],
    );
    assert!(ws_error(&values, 1).contains("traversal"));
    assert!(ws_error(&values, 2).contains("traversal"));
    assert!(ws_error(&values, 3).contains("relative"));
    assert!(ws_error(&values, 4).contains("outside"));
    assert!(ws_error(&values, 5).contains("outside"));
    let list = tool_text(response(&values, 6));
    let text = list.to_string();
    assert!(text.contains("ok.txt"), "{text}");
    assert!(!text.contains("link"), "symlinks are never listed: {text}");
    let grep = tool_text(response(&values, 7));
    assert_eq!(grep["matches"].as_array().expect("matches").len(), 0, "{grep}");
    assert!(ws_error(&values, 8).contains("traversal"));
}

#[test]
fn workspace_tools_deny_env_and_key_files() {
    let env = TestEnv::new();
    let project = project_name(&env);
    write_file(&env, ".env", "API_KEY=supersecretvalue1\n");
    write_file(&env, ".env.production", "DB=postgres\n");
    write_file(&env, "deploy/server.pem", "pem-body-needle\n");
    write_file(&env, "keys/id_ed25519", "needle\n");
    write_file(
        &env,
        "notes/plain.txt",
        &format!(
            "-----{}",
            "BEGIN OPENSSH PRIVATE KEY-----\nAAAAneedleBBBB\n-----END OPENSSH PRIVATE KEY-----\n"
        ),
    );
    write_file(&env, "src/main.rs", "fn main() { /* needle */ }\n");
    std::os::unix::fs::symlink(env.project_path().join(".env"), env.project_path().join("innocent.txt"))
        .expect("symlink");
    let values = ws_calls(
        &env,
        &[
            ("workspace_read", json!({"project": project, "path": ".env"})),
            ("workspace_read", json!({"project": project, "path": ".env.production"})),
            (
                "workspace_read",
                json!({"project": project, "path": "deploy/server.pem"}),
            ),
            ("workspace_read", json!({"project": project, "path": "keys/id_ed25519"})),
            ("workspace_read", json!({"project": project, "path": "notes/plain.txt"})),
            ("workspace_read", json!({"project": project, "path": "innocent.txt"})),
            ("workspace_list", json!({"project": project})),
            ("workspace_grep", json!({"project": project, "pattern": "needle"})),
            (
                "workspace_grep",
                json!({"project": project, "pattern": "supersecretvalue1"}),
            ),
        ],
    );
    for id in 1..=6 {
        let text = ws_error(&values, id);
        assert!(text.contains("secret") || text.contains("outside"), "{id}: {text}");
        assert!(
            !text.contains("supersecretvalue1") && !text.contains("AAAAneedle"),
            "{text}"
        );
    }
    let listing = tool_text(response(&values, 7)).to_string();
    for hidden in [".env", "server.pem", "id_ed25519", "innocent"] {
        assert!(!listing.contains(hidden), "{hidden} listed: {listing}");
    }
    let grep = tool_text(response(&values, 8));
    let hits: Vec<&str> = grep["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter_map(|m| m["path"].as_str())
        .collect();
    assert_eq!(hits, ["src/main.rs"], "only the plain source file is searched: {grep}");
    let secret = tool_text(response(&values, 9));
    assert_eq!(secret["matches"].as_array().expect("matches").len(), 0, "{secret}");
}

#[test]
fn workspace_read_redacts_secret_patterns() {
    let env = TestEnv::new();
    let project = project_name(&env);
    let gh_token = format!("{}{}", "ghp", "_abcdefghijklmnopqrstuvwxyz0123456789");
    let aws_key = format!("{}{}", "AKIA", "ABCDEFGHIJKLMNOP");
    let body = [
        "password = \"hunter2hunter2\"".to_string(),
        format!("export GITHUB_TOKEN={gh_token}"),
        "url = postgres://admin:s3cretpass@db.example.com/app".to_string(),
        "Authorization: Bearer abc.def.ghi-longvalue".to_string(),
        format!("key {aws_key} end"),
        "nothing to see here".to_string(),
    ]
    .join("\n");
    write_file(&env, "config.toml", &body);
    let values = ws_calls(
        &env,
        &[("workspace_read", json!({"project": project, "path": "config.toml"}))],
    );
    let read = tool_text(response(&values, 1));
    let text = read["text"].as_str().expect("text");
    for leaked in [
        "hunter2hunter2",
        &gh_token[..10],
        "s3cretpass",
        "abc.def.ghi-longvalue",
        aws_key.as_str(),
    ] {
        assert!(!text.contains(leaked), "{leaked} leaked: {text}");
    }
    assert!(text.contains("[REDACTED"), "{text}");
    assert!(text.contains("nothing to see here"), "ordinary text survives: {text}");
    assert!(text.contains("db.example.com"), "{text}");
}

#[test]
fn workspace_outputs_are_truncated() {
    let env = TestEnv::new();
    let project = project_name(&env);
    let many: String = (1..=3000).map(|n| format!("line {n}\n")).collect();
    write_file(&env, "big.txt", &many);
    let wide: String = (0..400)
        .map(|n| format!("wide line number {n} {}\n", "x".repeat(300)))
        .collect();
    write_file(&env, "wide.txt", &wide);
    for n in 0..30 {
        write_file(&env, &format!("many/f{n:02}.txt"), "x\n");
    }
    let values = ws_calls(
        &env,
        &[
            (
                "workspace_read",
                json!({"project": project, "path": "big.txt", "max_lines": 5000}),
            ),
            (
                "workspace_read",
                json!({"project": project, "path": "wide.txt", "max_lines": 1000}),
            ),
            (
                "workspace_list",
                json!({"project": project, "path": "many", "max_entries": 10}),
            ),
            (
                "workspace_grep",
                json!({"project": project, "pattern": "line", "max_matches": 7, "path": "big.txt"}),
            ),
        ],
    );
    let big = tool_text(response(&values, 1));
    assert_eq!(big["text"].as_str().expect("text").lines().count(), 1000, "line cap");
    assert_eq!(big["truncated"], true);
    let wide = tool_text(response(&values, 2));
    assert!(wide["text"].as_str().expect("text").len() <= 64 * 1024, "byte cap");
    assert_eq!(wide["truncated"], true);
    let list = tool_text(response(&values, 3));
    assert_eq!(list["entries"].as_array().expect("entries").len(), 10);
    assert_eq!(list["truncated"], true);
    let grep = tool_text(response(&values, 4));
    assert_eq!(grep["matches"].as_array().expect("matches").len(), 7);
    assert_eq!(grep["truncated"], true);
}

#[test]
fn workspace_tools_are_scoped_to_the_named_project() {
    let env = TestEnv::new();
    let other_dir = tempfile::tempdir().expect("other project");
    std::fs::write(other_dir.path().join("other.txt"), "other-only-needle\n").expect("other file");
    let store = Store::open(&NodePaths::new(env.home_path())).expect("store");
    let now = store.clock().now();
    store
        .upsert_project(&Project {
            name: stackspirit_protocol::ProjectName::parse("other").expect("slug"),
            path: other_dir.path().display().to_string(),
            remote_url: None,
            default_branch: "main".to_owned(),
            config: serde_json::to_value(&env.config).expect("config json"),
            created_at: now,
            updated_at: now,
        })
        .expect("other project row");
    write_file(&env, "mine.txt", "mine-only-needle\n");
    let project = project_name(&env);
    let values = ws_calls(
        &env,
        &[
            ("workspace_grep", json!({"project": "other", "pattern": "needle"})),
            ("workspace_grep", json!({"project": project, "pattern": "needle"})),
            ("workspace_read", json!({"project": project, "path": "other.txt"})),
            ("workspace_read", json!({"project": "ghost", "path": "x"})),
            ("workspace_read", json!({"path": "x"})),
            ("workspace_list", json!({"project": "_node"})),
        ],
    );
    let theirs = tool_text(response(&values, 1));
    assert_eq!(theirs["project"], "other");
    let hits: Vec<&str> = theirs["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter_map(|m| m["path"].as_str())
        .collect();
    assert_eq!(hits, ["other.txt"], "{theirs}");
    let mine = tool_text(response(&values, 2));
    let hits: Vec<&str> = mine["matches"]
        .as_array()
        .expect("matches")
        .iter()
        .filter_map(|m| m["path"].as_str())
        .collect();
    assert_eq!(hits, ["mine.txt"], "{mine}");
    assert!(ws_error(&values, 3).contains("not_found"));
    assert!(ws_error(&values, 4).contains("not_found"));
    assert!(ws_error(&values, 5).contains("project"));
    assert!(ws_error(&values, 6).contains("node project"));
}

#[test]
fn workspace_git_status_and_diff_are_redacted_and_skip_secret_files() {
    let env = TestEnv::new();
    let project = project_name(&env);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(env.project_path())
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    write_file(&env, "app.txt", "one\n");
    write_file(&env, ".env", "A=1\n");
    git(&["add", "-f", "."]);
    git(&["commit", "-q", "-m", "init"]);
    write_file(&env, "app.txt", "one\ntoken = \"abcdef123456secret\"\n");
    write_file(&env, ".env", "A=2-env-leak-value\n");
    let values = ws_calls(
        &env,
        &[
            ("workspace_git_status", json!({"project": project})),
            ("workspace_git_diff", json!({"project": project})),
            ("workspace_git_diff", json!({"project": project, "path": ".env"})),
            ("workspace_git_diff", json!({"project": project, "max_lines": 3})),
        ],
    );
    let status = tool_text(response(&values, 1));
    let text = status["status"].as_str().expect("status");
    assert!(text.contains("app.txt"), "{text}");
    assert!(!text.contains(".env"), "{text}");
    assert_eq!(status["omitted_secret_paths"], 1);
    let diff = tool_text(response(&values, 2));
    let text = diff["diff"].as_str().expect("diff");
    assert!(text.contains("+one") || text.contains("token"), "{text}");
    assert!(
        !text.contains("abcdef123456secret") && !text.contains("env-leak-value"),
        "{text}"
    );
    assert_eq!(diff["omitted_secret_files"], 1);
    assert!(ws_error(&values, 3).contains("secret"));
    let short = tool_text(response(&values, 4));
    assert_eq!(short["diff"].as_str().expect("diff").lines().count(), 3);
    assert_eq!(short["truncated"], true);
}

const HARNESS_IDS: [&str; 27] = [
    "opencode",
    "claude-code",
    "claude-desktop",
    "codex",
    "cursor-cli",
    "cursor-desktop",
    "gemini-cli",
    "antigravity",
    "aider",
    "goose",
    "github-copilot",
    "auggie",
    "kiro",
    "cline",
    "kilo",
    "qwen-code",
    "mistral-vibe",
    "kimi-code",
    "minimax-code",
    "glm-agent",
    "pi-acp",
    "devin-cli",
    "factory-droid",
    "grok-build",
    "junie",
    "crush",
    "amp",
];

/// Runs `stackspirit [--json] harness ...` in-process and returns (code, stdout, stderr).
fn harness_cli(env: &TestEnv, json: bool, args: &[&str]) -> (i32, String, String) {
    let mut argv = vec![
        "stackspirit".to_owned(),
        "--home".to_owned(),
        env.home_path().display().to_string(),
        "--project".to_owned(),
        env.project_path().display().to_string(),
    ];
    if json {
        argv.push("--json".to_owned());
    }
    argv.push("harness".to_owned());
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let mut io = BufferIo::new("");
    let code = stackspirit_cli::run(argv, &mut io);
    (code, io.stdout(), io.stderr())
}

fn harness_cli_json(env: &TestEnv, args: &[&str]) -> (i32, Value, String) {
    let (code, stdout, stderr) = harness_cli(env, true, args);
    (code, serde_json::from_str(&stdout).unwrap_or(Value::Null), stderr)
}

fn assert_capability_record(record: &Value) {
    let id = record["id"].as_str().expect("id");
    let placement = record["placement"].as_array().expect("placement");
    let mode = record["remote_chat_mode"].as_str().expect("mode");
    assert!(
        ["native_http_sse", "mcp_surface_only", "ssh_pty"].contains(&mode),
        "{id}: {mode}"
    );
    if mode == "mcp_surface_only" {
        assert_eq!(placement, &[json!("local_surface_only")], "{id}");
    } else {
        assert_eq!(placement, &[json!("local"), json!("home")], "{id}");
    }
    for key in [
        "streaming",
        "stop_mid_turn",
        "image_attachments",
        "survives_laptop_sleep",
    ] {
        assert!(record["supports"][key].is_boolean(), "{id}.{key}: {record}");
    }
    assert!(
        record["how_to_connect"].as_str().is_some_and(|text| !text.is_empty()),
        "{id}"
    );
}

#[test]
fn harness_cli_ls_json_lists_every_harness() {
    let env = TestEnv::new();
    let (code, value, stderr) = harness_cli_json(&env, &["ls"]);
    assert_eq!(code, 0, "{stderr}");
    let list = value["harnesses"].as_array().expect("harnesses");
    let ids: Vec<&str> = list.iter().filter_map(|r| r["id"].as_str()).collect();
    assert_eq!(ids, HARNESS_IDS);
    list.iter().for_each(assert_capability_record);
    let (code, text, stderr) = harness_cli(&env, false, &["ls"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        text.contains("antigravity") && text.contains("mcp_surface_only"),
        "{text}"
    );
}

#[test]
fn harness_cli_info_names_the_connect_steps() {
    let env = TestEnv::new();
    let (code, opencode, stderr) = harness_cli_json(&env, &["info", "opencode"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(opencode["remote_chat_mode"], "native_http_sse");
    let (code, agy, stderr) = harness_cli_json(&env, &["info", "antigravity"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(agy["placement"], json!(["local_surface_only"]));
    assert!(
        agy["how_to_connect"]
            .as_str()
            .is_some_and(|t| t.contains("handoff-config --client antigravity"))
    );
    for id in HARNESS_IDS {
        let (code, record, stderr) = harness_cli_json(&env, &["info", id]);
        assert_eq!(code, 0, "{id}: {stderr}");
        assert_capability_record(&record);
    }
    let (code, _, _) = harness_cli(&env, true, &["info", "no-such-harness"]);
    assert_ne!(code, 0);
}

#[test]
fn mcp_harness_capabilities_lists_and_filters() {
    let env = TestEnv::new();
    let values = ws_calls(
        &env,
        &[
            ("harness_capabilities", json!({})),
            ("harness_capabilities", json!({"id": "antigravity"})),
            ("harness_capabilities", json!({"id": "nope"})),
        ],
    );
    let all = tool_text(response(&values, 1));
    let list = all["harnesses"].as_array().expect("harnesses");
    let ids: Vec<&str> = list.iter().filter_map(|r| r["id"].as_str()).collect();
    assert_eq!(ids, HARNESS_IDS);
    list.iter().for_each(assert_capability_record);
    let one = tool_text(response(&values, 2));
    assert_eq!(one["remote_chat_mode"], "mcp_surface_only", "{one}");
    assert!(ws_error(&values, 3).contains("known ids"));
}

/// Writes the agent's `status.json` with only the connection state the proxy reads.
fn write_agent_connection_state(state_dir: &Path, connection: &str) {
    let status = json!({"connection": connection, "pending_spool_bytes": 0});
    std::fs::write(state_dir.join("status.json"), status.to_string()).expect("status.json");
}

/// Serves `offline_replies` agent `home_offline` answers, then one successful result.
///
/// Returns the number of tool calls the fake agent received.
fn serve_offline_then_ok(listener: UnixListener, offline_replies: usize) -> std::thread::JoinHandle<usize> {
    listener.set_nonblocking(true).expect("nonblocking listener");
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut served = 0usize;
        while Instant::now() < deadline {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                    // Stop once the proxy has gone quiet after at least one call.
                    if served > 0 && Instant::now() + Duration::from_secs(14) > deadline {
                        break;
                    }
                    continue;
                }
                Err(error) => panic!("fake agent accept failed: {error}"),
            };
            stream.set_nonblocking(false).expect("blocking stream");
            let mut line = String::new();
            BufReader::new(stream.try_clone().expect("clone stream"))
                .read_line(&mut line)
                .expect("read request");
            let request: Value = serde_json::from_str(&line).expect("request JSON");
            let request_id = request["request_id"].as_str().expect("request id").to_owned();
            served += 1;
            let reply = if served <= offline_replies {
                json!({"kind": "tool_result", "request_id": request_id, "error": {
                    "code": "home_offline",
                    "message": "the agent is not connected to the home; start `stackspirit agent run`",
                    "retryable": true,
                }})
            } else {
                json!({"kind": "tool_result", "request_id": request_id, "result": {
                    "content": [{"type": "text", "text": "{\"ok\":true}"}],
                    "isError": false,
                }})
            };
            let mut bytes = serde_json::to_vec(&reply).expect("reply JSON");
            bytes.push(b'\n');
            stream.write_all(&bytes).expect("write reply");
            if served > offline_replies {
                break;
            }
        }
        served
    })
}

#[test]
fn mcp_proxy_recovers_inside_the_grace_window_when_the_agent_is_reconnecting() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    bind_surface_session(home.path(), PROXY_SURFACE, &SessionId::new());
    write_agent_connection_state(home.path(), "reconnecting");
    let handle = serve_offline_then_ok(bind_fake_agent_socket(&socket), 2);
    let input = format!("{}\n", tool_call(1, "fleet_status", json!({})));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(
        handle.join().expect("fake agent"),
        3,
        "two offline answers then success"
    );
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(result["result"]["content"][0]["text"], "{\"ok\":true}");
}

#[test]
fn mcp_proxy_reports_home_reconnecting_when_the_grace_window_runs_out() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    bind_surface_session(home.path(), PROXY_SURFACE, &SessionId::new());
    write_agent_connection_state(home.path(), "reconnecting");
    let handle = serve_offline_then_ok(bind_fake_agent_socket(&socket), usize::MAX);
    let started = Instant::now();
    let input = format!("{}\n", tool_call(1, "fleet_status", json!({})));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    let waited = started.elapsed();
    assert_eq!(code, 0, "{stderr}");
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["isError"], true, "{result}");
    assert_eq!(result["result"]["code"], "home_reconnecting", "{result}");
    assert_eq!(result["result"]["retryable"], true, "{result}");
    let text = result["result"]["content"][0]["text"].as_str().expect("text");
    assert!(text.contains("reconnecting"), "{text}");
    assert!(!text.contains("start `stackspirit agent run`"), "{text}");
    assert!(
        waited >= Duration::from_secs(4) && waited < Duration::from_secs(15),
        "the grace window is bounded near 5s, waited {waited:?}"
    );
    drop(handle);
}

#[test]
fn mcp_proxy_does_not_wait_when_the_agent_is_stopped() {
    let home = tempfile::tempdir().expect("temp home");
    let socket = home.path().join("agent.sock");
    bind_surface_session(home.path(), PROXY_SURFACE, &SessionId::new());
    write_agent_connection_state(home.path(), "stopped");
    let handle = serve_offline_then_ok(bind_fake_agent_socket(&socket), usize::MAX);
    let started = Instant::now();
    let input = format!("{}\n", tool_call(1, "fleet_status", json!({})));
    let (code, stdout, stderr) = run_mcp_proxy(home.path(), &socket, PROXY_SURFACE, &input);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a stopped agent must fail fast"
    );
    let values = responses(&stdout);
    let result = response(&values, 1);
    assert_eq!(result["result"]["code"], "home_offline", "{result}");
    let text = result["result"]["content"][0]["text"].as_str().expect("text");
    assert!(text.contains("start `stackspirit agent run`"), "{text}");
    assert!(!text.contains("home_reconnecting"), "{text}");
    drop(handle);
}
