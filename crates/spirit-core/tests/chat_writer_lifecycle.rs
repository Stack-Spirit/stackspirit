//! Hermetic lifecycle tests for `docs/SESSION-TAKEOVER.md` Phase 4.
//!
//! Every test runs the checked-in fake `stackspirit` from `tests/fixtures/fake-stackspirit/` through
//! a private temporary `PATH` and `STACKSPIRIT_AGENT_HOME`. No test touches a real STACKSPIRIT home,
//! `~/.stackspirit`, `~/.stackspirit-agent`, the keychain, the network or a real engine. The loopback
//! "engine" is a local fake server on a private port.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};

use spirit_core::engine::chat::{
    ChatAccess, ChatEngine, ChatEvent, ChatLogQuery, ChatModelTier, ChatModelView, ChatSessionId,
    ChatSessionLocation, ChatSessionView, ChatStartInput, ChatWriterConfig, ChatWriterReason,
    ChatWriterState, LocalChatProvider, StackspiritEndpointResolver,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};

const HOME_SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const NATIVE: &str = "ses_fake_native";
const ENGINE_CREDENTIAL: &str = "fake-engine-credential";

static CANARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn canary() -> String {
    let sequence = CANARY_SEQUENCE.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!(
        "fake-lease-canary-{}-{sequence}-{nanos}",
        std::process::id()
    )
}

/// Inherited `PATH` directories minus any that hold a host `stackspirit` or `stackspirit`, so a
/// host install cannot shadow the fake binary under test.
fn host_path_without_engines() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|existing| {
            std::env::split_paths(&existing)
                .filter(|dir| !dir.join("stackspirit").exists())
                .collect()
        })
        .unwrap_or_default()
}

fn path_with(dir: &Path) -> std::ffi::OsString {
    let mut paths = vec![dir.to_path_buf()];
    paths.extend(host_path_without_engines());
    std::env::join_paths(paths).expect("join fake PATH")
}

async fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    predicate()
}

async fn wait_for_writer_state(
    provider: &LocalChatProvider,
    session: &ChatSessionId,
    expected: ChatWriterState,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if provider
            .writer_view(session)
            .await
            .is_some_and(|view| view.state == expected)
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct FakeStackspirit {
    /// Keeps the private temporary tree alive for the whole test.
    #[allow(dead_code)]
    dir: tempfile::TempDir,
    bin: PathBuf,
    state: PathBuf,
    canary: String,
}

impl FakeStackspirit {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fake stackspirit temp dir");
        let bin = dir.path().join("bin");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&bin).expect("fake bin dir");
        std::fs::create_dir_all(&state).expect("fake state dir");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fake-stackspirit/stackspirit");
        let binary = bin.join("stackspirit");
        // Symlink, never copy: writing an executable while sibling tests fork makes the
        // exec fail with ETXTBSY, which a probe would misreport as `NotHome`.
        std::os::unix::fs::symlink(&source, &binary).expect("link fake stackspirit");
        let canary = canary();
        let fake = Self {
            dir,
            bin,
            state,
            canary,
        };
        fake.write("mode", "attach-grant");
        fake.write("canary", &fake.canary);
        fake.write("session", HOME_SESSION);
        fake.write("native", NATIVE);
        fake.write("node", "fake-node");
        fake
    }

    fn write(&self, name: &str, value: &str) {
        std::fs::write(self.state.join(name), value).expect("write fake state");
    }

    fn set_mode(&self, mode: &str) {
        self.write("mode", mode);
    }

    fn set_url(&self, url: &str) {
        self.write("url", url);
    }

    fn path(&self) -> std::ffi::OsString {
        path_with(&self.bin)
    }

    fn config(&self) -> ChatWriterConfig {
        ChatWriterConfig::new()
            .with_path_env(self.path())
            .with_agent_home(self.state.clone())
            .with_home_env(self.state.clone())
            // A per-test surface dir: the default shared one persists `last_held` across
            // tests and runs, so a later `start` would reclaim the lease instead of staying
            // read-only.
            .with_surface_dir(&self.state)
            .with_probe_timeout(Duration::from_secs(2))
            .with_attach_timeout(Duration::from_secs(2))
            .with_release_timeout(Duration::from_secs(2))
            .with_attach_drain_timeout(Duration::from_millis(300))
            .with_watch_interval(Duration::from_millis(25))
            .with_watch_retry_delay(Duration::from_millis(20))
    }

    fn resolver(&self) -> StackspiritEndpointResolver {
        StackspiritEndpointResolver::with_path_env(self.path())
            .with_agent_home(self.state.clone())
            .with_home_env(self.state.clone())
    }

    fn attach_count(&self) -> u32 {
        std::fs::read_to_string(self.state.join("attach-count"))
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    }

    fn surface_ids(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("surface-ids.log"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn left(&self) -> bool {
        self.state.join("left").exists()
    }

    #[allow(dead_code)]
    fn released(&self) -> bool {
        self.state.join("released").exists()
    }

    fn stdin_open(&self) -> bool {
        self.state.join("stdin-open").exists()
    }

    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.state.join("attach-pid"))
            .ok()
            .and_then(|value| value.trim().parse().ok())
    }

    /// Asserts the canary token appears in no app-visible file.
    ///
    /// `canary` is the test's planted input, so it is the one state file excluded.
    fn assert_no_token_leak(&self, app_dir: &Path) {
        for path in files_under(app_dir) {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                !text.contains(&self.canary),
                "the canary token leaked into {}",
                path.display()
            );
        }
        for path in files_under(&self.state) {
            if path.file_name().is_some_and(|name| name == "canary") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                !text.contains(&self.canary),
                "the canary token leaked into {}",
                path.display()
            );
        }
    }
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            files.push(path);
        }
    }
    files
}

struct PanicEngine;

#[async_trait]
impl ChatEngine for PanicEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("a global/project writer test must never start the bundled engine");
    }
}

fn global_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Global,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

#[derive(Clone)]
struct RequestRecord {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct ServerState {
    expected_auth: Option<String>,
    sessions: HashMap<String, Vec<Value>>,
    requests: Vec<RequestRecord>,
    assistant_text: String,
    assistant_delay: Duration,
    append_assistant: bool,
    /// Emulates OpenCode 2.x: HTML on unprefixed `/session`, `{data}` JSON and the
    /// `/prompt` turn route under `/api`.
    api_mode: bool,
}

struct FakeEngine {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeEngine {
    fn new(expected_auth: Option<String>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake engine");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake engine");
        let port = listener.local_addr().expect("fake engine addr").port();
        let mut sessions = HashMap::new();
        sessions.insert(
            NATIVE.to_owned(),
            vec![json!({
                "info": {"id": "msg_welcome", "role": "assistant", "sessionID": NATIVE,
                         "time": {"created": 1_796_032_801_000_i64}},
                "parts": [{"type": "text", "text": "Welcome back"}],
            })],
        );
        let state = Arc::new(Mutex::new(ServerState {
            expected_auth,
            sessions,
            requests: Vec::new(),
            assistant_text: "LATE ANSWER".to_owned(),
            assistant_delay: Duration::ZERO,
            append_assistant: false,
            api_mode: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || serve(listener, thread_state, thread_stop));
        Self {
            port,
            state,
            stop,
            thread: Some(handle),
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn requests(&self) -> Vec<RequestRecord> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requests
            .clone()
    }

    fn enable_api_mode(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .api_mode = true;
    }

    fn enable_async_reply(&self, delay: Duration) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.append_assistant = true;
        state.assistant_delay = delay;
    }

    fn set_assistant_delay(&self, delay: Duration) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .assistant_delay = delay;
    }

    /// The app server recreated its session: the old native id is gone and a new one
    /// holds `messages`.
    fn recreate_native(&self, new_id: &str, messages: Vec<Value>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.sessions.remove(NATIVE);
        state.sessions.insert(new_id.to_owned(), messages);
    }

    /// Adds an authoritative assistant message to the native log, as the home engine
    /// would after a drained or continued turn.
    fn add_assistant(&self, text: &str) {
        if let Some(log) = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get_mut(NATIVE)
        {
            log.push(json!({
                "info": {"id": format!("msg_home_{}", now_ms()), "role": "assistant",
                         "sessionID": NATIVE, "time": {"created": now_ms()}},
                "parts": [{"type": "text", "text": text}],
            }));
        }
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn serve(listener: TcpListener, state: Arc<Mutex<ServerState>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let state = Arc::clone(&state);
                thread::spawn(move || handle_connection(stream, state));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return,
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<RequestRecord> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Some(RequestRecord {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let path = request.path.split('?').next().unwrap_or(&request.path);
    let auth_ok = {
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .expected_auth
            .as_ref()
            .is_none_or(|expected| request.headers.get("authorization") == Some(expected))
    };
    if !auth_ok {
        write_json(&mut stream, 401, &json!({"error": "auth"}));
        return;
    }
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requests
        .push(request.clone());
    let api_mode = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .api_mode;
    if api_mode {
        if request.method == "GET" && path == "/session" {
            let body = b"<!doctype html><html></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
            return;
        }
        if request.method == "GET" && path == "/api/event" {
            let body = b"<!doctype html><html></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
            return;
        }
        if let Some(rest) = path.strip_prefix("/api/session/") {
            handle_api_session_route(
                &mut stream,
                &state,
                &request.method,
                &format!("/session/{rest}"),
                &request.body,
            );
            return;
        }
    }
    match (request.method.as_str(), path) {
        ("GET", "/global/health") => {
            write_json(
                &mut stream,
                200,
                &json!({"healthy": true, "version": "1.19.5"}),
            );
        }
        ("GET", "/session") => {
            write_json(&mut stream, 200, &json!({"data": []}));
        }
        ("GET", "/api/session") => {
            write_json(&mut stream, 200, &json!({"data": []}));
        }
        ("GET", "/event") => {
            write_json(&mut stream, 404, &json!({}));
        }
        _ => handle_session_route(&mut stream, &state, &request.method, path, &request.body),
    }
}

/// OpenCode 2.x routes: `POST .../prompt` takes `{ id?, text, files? }` and ignores `system`.
fn handle_api_session_route(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    method: &str,
    path: &str,
    body: &str,
) {
    if let Some(id) = path
        .strip_prefix("/session/")
        .and_then(|rest| rest.strip_suffix("/prompt"))
        && method == "POST"
    {
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let text = parsed
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut guard = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(log) = guard.sessions.get_mut(id) else {
            drop(guard);
            write_json(stream, 404, &json!({}));
            return;
        };
        log.push(json!({"type": "user", "id": format!("usr_{}", now_ms()),
                        "text": text, "time": {"created": now_ms()}}));
        let reply = guard.append_assistant.then(|| guard.assistant_text.clone());
        let delay = guard.assistant_delay;
        drop(guard);
        if let Some(reply) = reply {
            // OpenCode 2.x acknowledges the prompt and writes the reply to the log later.
            let state = Arc::clone(state);
            let id = id.to_owned();
            thread::spawn(move || {
                thread::sleep(delay);
                if let Some(log) = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .sessions
                    .get_mut(&id)
                {
                    log.push(
                        json!({"type": "assistant", "id": "msg_v2_reply", "agent": "build",
                        "content": [{"type": "text", "text": reply}],
                        "time": {"created": now_ms()}}),
                    );
                }
            });
        }
        write_json(stream, 200, &json!({"data": {}}));
        return;
    }
    if let Some(id) = path
        .strip_prefix("/session/")
        .and_then(|rest| rest.strip_suffix("/message"))
        && method == "GET"
    {
        let messages = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .get(id)
            .cloned();
        match messages {
            Some(messages) => write_json(stream, 200, &json!({ "data": messages })),
            None => write_json(stream, 404, &json!({})),
        }
        return;
    }
    handle_session_route(stream, state, method, path, body);
}

fn handle_session_route(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    method: &str,
    path: &str,
    body: &str,
) {
    let Some(rest) = path.strip_prefix("/session/") else {
        write_json(stream, 404, &json!({}));
        return;
    };
    if let Some(id) = rest.strip_suffix("/message") {
        if method == "POST" {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let Some(user_id) = parsed.get("messageID").and_then(Value::as_str) else {
                write_json(
                    stream,
                    400,
                    &json!({"name": "BadRequest", "data": {"message": "missing messageID"}}),
                );
                return;
            };
            let user_id = user_id.to_owned();
            let text = parsed
                .get("parts")
                .and_then(Value::as_array)
                .and_then(|parts| {
                    parts
                        .iter()
                        .find(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                })
                .and_then(|part| part.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let (exists, assistant_text, delay, append) = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let exists = state.sessions.contains_key(id);
                if exists && let Some(log) = state.sessions.get_mut(id) {
                    log.push(json!({
                        "info": {"id": user_id, "role": "user", "sessionID": id,
                                 "time": {"created": now_ms()}},
                        "parts": [{"type": "text", "text": text}],
                    }));
                }
                (
                    exists,
                    state.assistant_text.clone(),
                    state.assistant_delay,
                    state.append_assistant,
                )
            };
            if !exists {
                write_json(stream, 404, &json!({}));
                return;
            }
            // A late response is deliberately not appended to the home log: the test
            // proves the app must ignore it and backfill the authoritative log instead.
            thread::sleep(delay);
            let assistant = json!({
                "info": {"id": "msg_assistant", "role": "assistant", "sessionID": id,
                         "time": {"created": now_ms()}},
                "parts": [{"type": "text", "text": assistant_text}],
            });
            if append
                && let Some(log) = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .sessions
                    .get_mut(id)
            {
                log.push(assistant.clone());
            }
            write_json(stream, 200, &assistant);
            return;
        }
        let messages = {
            let state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.sessions.get(id).cloned()
        };
        match messages {
            Some(messages) => write_json(stream, 200, &Value::Array(messages)),
            None => write_json(stream, 404, &json!({})),
        }
        return;
    }
    if method != "GET" {
        write_json(stream, 405, &json!({}));
        return;
    }
    let exists = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sessions
        .contains_key(rest);
    if exists {
        write_json(stream, 200, &json!({"id": rest, "title": "Chat"}));
    } else {
        write_json(stream, 404, &json!({}));
    }
}

fn write_json(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let value = (first << 16) | (second << 8) | third;
        output.push(TABLE[((value >> 18) & 63) as usize] as char);
        output.push(TABLE[((value >> 12) & 63) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

fn expected_auth() -> String {
    format!(
        "Basic {}",
        base64(format!("opencode:{ENGINE_CREDENTIAL}").as_bytes())
    )
}

fn provider_with_writer(
    fake: &FakeStackspirit,
    engine: Arc<dyn ChatEngine>,
    workspace: &Path,
) -> LocalChatProvider {
    LocalChatProvider::new(engine, workspace.to_path_buf())
        .with_endpoint_resolver(Arc::new(fake.resolver()))
        .with_chat_writer(fake.config())
}

async fn wait_for_lost_session(
    events: &mut tokio::sync::broadcast::Receiver<ChatEvent>,
    session: &ChatSessionId,
    timeout: Duration,
) -> Option<ChatSessionView> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .ok()?
            .ok()?;
        if let ChatEvent::Session { session: view, .. } = event
            && view.session == session.clone()
            && view
                .writer
                .as_ref()
                .is_some_and(|writer| writer.state == ChatWriterState::Lost)
        {
            return Some(*view);
        }
    }
}

fn joined_log(page: &spirit_core::engine::chat::ChatLogPage) -> String {
    page.messages
        .iter()
        .flat_map(|message| message.text.iter())
        .cloned()
        .collect::<Vec<String>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watcher_loss_flips_the_session_lost_and_releases_the_child() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    let mut events = provider.subscribe();

    let available = provider.start(&global_input()).await.unwrap();
    assert_eq!(available.access, ChatAccess::ReadOnly);
    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(
        held.writer.expect("writer view").state,
        ChatWriterState::Held
    );
    assert!(wait_until(|| fake.stdin_open(), Duration::from_secs(1)).await);

    fake.set_mode("endpoint-other");
    let lost = wait_for_lost_session(&mut events, &ChatSessionId::Global, Duration::from_secs(3))
        .await
        .expect("the watcher must emit a lost session view");
    assert_eq!(lost.access, ChatAccess::ReadOnly);
    let holder = lost.ownership.and_then(|owner| owner.holder);
    assert_eq!(
        holder.as_deref(),
        Some("other-writer"),
        "the lost view must name the surface that replaced the lease"
    );
    let writer = lost.writer.expect("writer view");
    assert_eq!(writer.state, ChatWriterState::Lost);
    assert_eq!(writer.reason, Some(ChatWriterReason::LeaseLost));
    assert!(!writer.can_release);
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await,
        "a lost lease must reap the attach child"
    );
    assert_eq!(fake.attach_count(), 1, "the manager must not auto-retry");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_lease_fences_the_turn_and_backfills_from_the_home_log() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    engine.set_assistant_delay(Duration::from_millis(350));
    let workspace = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .expect("the held writer accepts the turn");
    assert!(
        wait_until(
            || engine
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path.ends_with("/message")),
            Duration::from_secs(2)
        )
        .await,
        "the turn must reach the grant endpoint"
    );
    // The home log gains an authoritative message while the direct POST is still in
    // flight. The late POST body says "LATE ANSWER" and is never appended by the engine.
    engine.add_assistant("Backfilled from the home");
    fake.set_mode("endpoint-other");
    assert!(
        wait_for_writer_state(
            &provider,
            &ChatSessionId::Global,
            ChatWriterState::Lost,
            Duration::from_secs(3)
        )
        .await,
        "the watcher must notice the replaced lease mid-turn"
    );
    // Let the delayed response arrive after the loss.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let page = provider
        .log(&ChatSessionId::Global, &Default::default())
        .await
        .expect("the home log stays readable after the loss");
    let text = joined_log(&page);
    assert!(
        text.contains("Backfilled from the home"),
        "the authoritative home log must be backfilled: {text}"
    );
    assert!(
        !text.contains("LATE ANSWER"),
        "a late response from a lost lease must not be appended: {text}"
    );
    assert!(
        text.contains("Hello?"),
        "the home log keeps the user turn: {text}"
    );
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await,
        "the fenced turn must still release the child"
    );
    fake.assert_no_token_leak(app.path());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_restart_re_resolves_the_grant_without_a_new_attach() {
    let fake = FakeStackspirit::new();
    let first = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", first.port()));
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    provider.start(&global_input()).await.unwrap();
    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(fake.attach_count(), 1);

    let second = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", second.port()));
    let refreshed = provider
        .attach(&ChatSessionId::Global)
        .await
        .expect("a held grant survives the engine restart");
    assert_eq!(refreshed.access, ChatAccess::Owner);
    assert_eq!(
        refreshed.writer.expect("writer view").state,
        ChatWriterState::Held,
        "the same grant is still held across the restart"
    );

    provider
        .send(&ChatSessionId::Global, "after restart")
        .await
        .unwrap();
    assert!(
        wait_until(
            || second
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path.ends_with("/message")),
            Duration::from_secs(2)
        )
        .await,
        "the re-resolved endpoint must serve the next turn"
    );
    assert!(
        !first
            .requests()
            .iter()
            .any(|request| request.method == "POST" && request.path.ends_with("/message")),
        "the dead port must not be used after re-resolution"
    );
    assert_eq!(
        fake.attach_count(),
        1,
        "an engine restart is not a new attach"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sleep_past_the_stale_window_is_lost_and_a_new_attach_uses_a_new_surface() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    // Keep the periodic watcher out of this test so the focus/resume probe is the first
    // check after the simulated sleep; a watcher loss would legitimately re-probe the
    // grant back to `available` before the assertion.
    let provider = LocalChatProvider::new(Arc::new(PanicEngine), workspace.path().to_path_buf())
        .with_endpoint_resolver(Arc::new(fake.resolver()))
        .with_chat_writer(fake.config().with_watch_interval(Duration::from_secs(30)));

    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    let first_surface = fake.surface_ids().pop().expect("the first grant surface");

    // Resume/focus after sleeping past the 60 s stale window: still ours, but stale.
    fake.write("owner-state", "stale");
    let lost = provider
        .probe_writer(&ChatSessionId::Global)
        .await
        .expect("the focus check reads the view");
    assert_eq!(lost.access, ChatAccess::ReadOnly);
    let writer = lost.writer.expect("writer view");
    assert_eq!(writer.state, ChatWriterState::Lost);
    assert_eq!(writer.reason, Some(ChatWriterReason::LeaseLost));
    let error = provider
        .send(&ChatSessionId::Global, "too late")
        .await
        .expect_err("a lost lease must refuse the pre-send check");
    assert_eq!(error.code, SpiritErrorCode::Refused);
    assert!(error.message.contains("chat_read_only"));
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await,
        "a stale lease must reap the old child"
    );

    let available = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(available.access, ChatAccess::ReadOnly);
    assert_eq!(
        available.writer.expect("writer view").state,
        ChatWriterState::Available,
        "the next takeover is an explicit new grant"
    );
    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(held.access, ChatAccess::Owner);
    let surfaces = fake.surface_ids();
    assert_eq!(surfaces.len(), 2, "the reissue is one new attach");
    assert_ne!(
        surfaces[1], first_surface,
        "the old surface must not be reused"
    );
    assert_ne!(surfaces[0], surfaces[1], "a reissue gets a new surface");
    assert_eq!(fake.attach_count(), 2);
    fake.assert_no_token_leak(app.path());
}

// ---- ss-253: Take over renders the merged history (home mirror + live log) ----

fn plant_mirror(fake: &FakeStackspirit, events: &[(&str, &str)]) {
    let rows: Vec<Value> = events
        .iter()
        .enumerate()
        .map(|(index, (kind, text))| {
            json!({"seq": index + 1, "type": kind, "ts": "2026-11-30T10:00:00.000Z",
                   "payload": {"text": text}})
        })
        .collect();
    fake.write(
        "tail.json",
        &serde_json::to_string(&json!({ "events": rows })).unwrap(),
    );
}

fn set_live_log(engine: &FakeEngine, messages: Vec<Value>) {
    engine
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sessions
        .insert(NATIVE.to_owned(), messages);
}

/// Small `created` offsets are relative to the mirror fixture's 2026-11-30T10:00:00Z, so
/// live and mirrored turns share one timeline.
fn live_message(id: &str, role: &str, text: &str, created: i64) -> Value {
    let created = if created < 1_000_000 {
        1_796_032_800_000 + created
    } else {
        created
    };
    json!({
        "info": {"id": id, "role": role, "sessionID": NATIVE, "time": {"created": created}},
        "parts": [{"type": "text", "text": text}],
    })
}

async fn log_texts(provider: &LocalChatProvider) -> Vec<String> {
    provider
        .log(
            &ChatSessionId::Global,
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap()
        .messages
        .iter()
        .map(|message| message.text.join("\n"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_renders_the_mirror_before_an_empty_live_log() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    plant_mirror(
        &fake,
        &[
            ("user.message", "q1"),
            ("assistant.message", "a1"),
            ("user.message", "q2"),
            ("assistant.message", "a2"),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();

    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "q2", "a2"]);

    // A later live message continues the mirrored turns, and a second takeover plus a
    // reload do not duplicate anything.
    engine.add_assistant("a3");
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "q2", "a2", "a3"]);
    provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "q2", "a2", "a3"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_twice_does_not_duplicate_a_turn() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(
        &engine,
        vec![
            live_message("msg_u2", "user", "q2", 3000),
            live_message("msg_a2", "assistant", "a2", 4000),
        ],
    );
    plant_mirror(
        &fake,
        &[
            ("user.message", "q1"),
            ("assistant.message", "a1"),
            ("user.message", "q2"),
            ("assistant.message", "a2"),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "q2", "a2"]);
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "q2", "a2"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_keeps_mirror_only_turns_even_when_the_live_log_is_longer() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(
        &engine,
        vec![
            live_message("msg_u1", "user", "live q", 1000),
            live_message("msg_a1", "assistant", "live a", 2000),
        ],
    );
    plant_mirror(
        &fake,
        &[
            ("user.message", "mirror q"),
            ("assistant.message", "mirror a"),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    // The mirror-only turns are older, so they sort above the live turns.
    assert_eq!(
        log_texts(&provider).await,
        ["mirror q", "mirror a", "live q", "live a"]
    );
}

const RECREATED: &str = "ses_recreated_fake_2";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_after_native_recreation_adopts_and_renders_mirror_plus_live_tail() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    plant_mirror(
        &fake,
        &[("user.message", "q1"), ("assistant.message", "a1")],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();

    engine.recreate_native(
        RECREATED,
        vec![live_message(
            "msg_live_tail",
            "assistant",
            "live tail",
            5000,
        )],
    );
    fake.write("native", RECREATED);

    let texts = log_texts(&provider).await;
    assert_eq!(texts, ["q1", "a1", "live tail"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_after_native_recreation_adopts_the_live_session() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    plant_mirror(
        &fake,
        &[("user.message", "q1"), ("assistant.message", "a1")],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();

    engine.recreate_native(
        RECREATED,
        vec![live_message(
            "msg_live_tail",
            "assistant",
            "live tail",
            5000,
        )],
    );
    fake.write("native", RECREATED);

    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .expect("a live orchestrator is adopted on takeover, not declared lost");
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(log_texts(&provider).await, ["q1", "a1", "live tail"]);
}

// ---------------------------------------------------------------------------
// ss-263: catalog and write capability are correct on the first render.
// ---------------------------------------------------------------------------

fn catalog_model(provider: &str, id: &str, variants: Option<&[&str]>) -> ChatModelView {
    ChatModelView {
        id: format!("{provider}/{id}"),
        label: id.to_owned(),
        provider: provider.to_owned(),
        tier: ChatModelTier::Byok,
        context_tokens: Some(64_000),
        variants: variants.map(|names| names.iter().map(|name| (*name).to_owned()).collect()),
    }
}

/// An engine whose catalog only changes when `refresh_models` re-reads `upstream`, like
/// the desktop adapter's cache after a provider is added in Settings.
struct CatalogEngine {
    live: Mutex<Vec<ChatModelView>>,
    upstream: Mutex<Vec<ChatModelView>>,
}

impl CatalogEngine {
    fn new(models: Vec<ChatModelView>) -> Arc<Self> {
        Arc::new(Self {
            live: Mutex::new(models.clone()),
            upstream: Mutex::new(models),
        })
    }

    fn add_provider(&self, model: ChatModelView) {
        self.upstream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(model);
    }
}

#[async_trait]
impl ChatEngine for CatalogEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("an orchestrator catalog test must never start the bundled engine");
    }

    fn available_models(&self) -> Vec<ChatModelView> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn refresh_models(&self) {
        let upstream = self
            .upstream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        *self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = upstream;
    }
}

fn catalog_session_models(view: &ChatSessionView) -> Vec<String> {
    view.available_models
        .as_ref()
        .map(|models| models.iter().map(|model| model.id.clone()).collect())
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catalog_change_reaches_an_open_chat_without_navigation() {
    let fake = FakeStackspirit::new();
    let engine_server = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine_server.port()));
    let catalog = CatalogEngine::new(vec![catalog_model("opencode", "big-pickle", None)]);
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, catalog.clone(), workspace.path());
    let mut events = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    let first = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(catalog_session_models(&first), ["opencode/big-pickle"]);
    while events.try_recv().is_ok() {}

    // A provider is added in Settings; the app asks the chat core to refresh.
    catalog.add_provider(catalog_model("deepseek", "deepseek-chat", None));
    provider.refresh_catalogs().await;

    let mut emitted = None;
    while let Ok(event) = events.try_recv() {
        if let ChatEvent::Session { session: view, .. } = event {
            emitted = Some(view);
        }
    }
    let emitted = emitted.expect("a catalog change emits a session view update");
    assert_eq!(
        catalog_session_models(&emitted),
        ["opencode/big-pickle", "deepseek/deepseek-chat"]
    );
    // The same chat, no navigation: the next view lists the new model too.
    let second = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(
        catalog_session_models(&second),
        ["opencode/big-pickle", "deepseek/deepseek-chat"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_returns_a_writable_seat_with_models_in_one_call_and_release_reverses_it() {
    let fake = FakeStackspirit::new();
    let engine_server = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine_server.port()));
    let catalog = CatalogEngine::new(vec![catalog_model("opencode", "big-pickle", None)]);
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, catalog.clone(), workspace.path());
    provider.start(&global_input()).await.unwrap();
    // A provider added after the chat opened is picked up by the take-over itself.
    catalog.add_provider(catalog_model("deepseek", "deepseek-chat", None));

    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    let writer = held.writer.as_ref().expect("writer view");
    assert_eq!(writer.state, ChatWriterState::Held);
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(
        catalog_session_models(&held),
        ["opencode/big-pickle", "deepseek/deepseek-chat"]
    );

    let released = provider
        .release_writer(&ChatSessionId::Global)
        .await
        .unwrap();
    assert_eq!(released.access, ChatAccess::ReadOnly);
    assert_ne!(
        released.writer.as_ref().map(|writer| writer.state),
        Some(ChatWriterState::Held)
    );
}

// ---- ss-285b: the first turn after Take over carries the cross-surface turns ----

fn message_posts(engine: &FakeEngine) -> Vec<Value> {
    engine
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/message"))
        .map(|request| serde_json::from_str(&request.body).unwrap_or(Value::Null))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_send_after_take_over_carries_unseen_turns_once() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    plant_mirror(
        &fake,
        &[
            ("user.message", "antigravity question"),
            ("assistant.message", "antigravity answer"),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();

    provider
        .send(&ChatSessionId::Global, "continue please")
        .await
        .unwrap();
    assert!(
        wait_until(|| message_posts(&engine).len() == 1, Duration::from_secs(3)).await,
        "the first turn reaches the engine"
    );
    let first = message_posts(&engine).remove(0);
    let system = first["system"]
        .as_str()
        .expect("system prompt on first turn");
    assert!(system.contains("[User] antigravity question"), "{system}");
    assert!(
        system.contains("[Assistant] antigravity answer"),
        "{system}"
    );
    assert!(system.contains("another StackSpirit surface"), "{system}");
    let visible = first["parts"][0]["text"].as_str().unwrap();
    assert_eq!(visible, "continue please", "the user text stays clean");

    // Wait for the turn to finish, then send again.
    let mut sent_second = false;
    for _ in 0..100 {
        if provider
            .send(&ChatSessionId::Global, "and again")
            .await
            .is_ok()
        {
            sent_second = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(sent_second, "the session returns to Ready");
    assert!(
        wait_until(|| message_posts(&engine).len() == 2, Duration::from_secs(3)).await,
        "the second turn reaches the engine"
    );
    let second = message_posts(&engine).remove(1);
    let leaked = second.get("system").and_then(Value::as_str).unwrap_or("");
    assert!(
        !leaked.contains("antigravity"),
        "the handoff block is not resent: {leaked}"
    );
}

fn prompt_posts(engine: &FakeEngine) -> Vec<Value> {
    engine
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/prompt"))
        .map(|request| serde_json::from_str(&request.body).unwrap_or(Value::Null))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_send_after_take_over_reaches_opencode_2x_prompt_and_keeps_the_transcript_clean() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    engine.enable_api_mode();
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    plant_mirror(
        &fake,
        &[
            ("user.message", "antigravity question"),
            ("assistant.message", "antigravity answer"),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    provider
        .send(&ChatSessionId::Global, "continue please")
        .await
        .unwrap();
    assert!(
        wait_until(|| prompt_posts(&engine).len() == 1, Duration::from_secs(3)).await,
        "the first 2.x turn reaches /api/session/:id/prompt"
    );
    let first = prompt_posts(&engine).remove(0);
    let text = first["text"].as_str().expect("prompt text");
    assert!(
        text.contains("[Cross-surface session context before takeover]"),
        "{text}"
    );
    assert!(text.contains("[User] antigravity question"), "{text}");
    assert!(text.contains("[Assistant] antigravity answer"), "{text}");
    assert!(text.ends_with("continue please"), "{text}");
    assert!(message_posts(&engine).is_empty(), "2.x never uses /message");

    // The engine echoes the preamble in its log; the transcript must show only the user text.
    let texts = log_texts(&provider).await;
    assert!(
        texts.iter().any(|text| text == "continue please"),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .all(|text| !text.contains("Cross-surface session context")),
        "no boilerplate in the transcript: {texts:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_2x_with_html_event_route_still_streams_the_reply_and_returns_ready() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    engine.enable_api_mode();
    engine.enable_async_reply(Duration::from_millis(1300));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    set_live_log(&engine, Vec::new());
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());
    let mut events = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    provider
        .send(&ChatSessionId::Global, "hello there")
        .await
        .unwrap();
    // No open(), no tab switch: the watcher must surface the reply and finish the turn.
    let mut saw_reply = false;
    let mut saw_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !(saw_reply && saw_done) {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        let text = format!("{event:?}");
        if text.contains("LATE ANSWER") {
            saw_reply = true;
        }
        if text.starts_with("Done") || text.contains("Done {") || text.contains("Done(") {
            saw_done = true;
        }
    }
    assert!(saw_reply, "the assistant reply is emitted without open()");
    assert!(saw_done, "the turn ends with a Done event");
    let state = provider.send(&ChatSessionId::Global, "again").await.is_ok();
    assert!(state, "the session returned to Ready");
}
