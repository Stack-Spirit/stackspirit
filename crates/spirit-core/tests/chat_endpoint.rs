//! Hermetic tests for the STACKSPIRIT local-orchestrator endpoint resolver and the Local
//! `global`/`project` attach path.
//!
//! The tests run a fake `stackspirit` executable on an injected `PATH` and a fake OpenCode v1
//! loopback server. No real STACKSPIRIT, agent, orchestrator, provider key or owner state is
//! touched. Every reported port, credential and session id in this file is generated at
//! runtime or is an obvious placeholder, and the assertions never print them.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};

use spirit_core::engine::chat::{
    ChatAccess, ChatEndpointResolver, ChatEngine, ChatEvent, ChatLogQuery, ChatModelView,
    ChatOwnershipView, ChatRole, ChatSessionId, ChatSessionLocation, ChatSessionState,
    ChatStartInput, HomeBridgeAttach, HomeBridgeEndpoint, HomeBridgeError, LocalChatProvider,
    StackspiritEndpointResolver, StreamSupport,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};

const NATIVE: &str = "ses_mirrored_fake_1";
const HOME_SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const WORKSPACE: &str = "/fake/orchestrator/workspace";

fn secret() -> String {
    ["not", "a", "real", "credential"].join("-")
}

fn model() -> ChatModelView {
    ChatModelView {
        id: "opencode/big-pickle".to_owned(),
        label: "Big Pickle".to_owned(),
        provider: "opencode".to_owned(),
        tier: spirit_core::engine::chat::ChatModelTier::Included,
        context_tokens: Some(128_000),
        variants: None,
    }
}

fn setup_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Setup,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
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

fn project_input(name: &str) -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Project(name.to_owned()),
        project: Some(name.to_owned()),
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

/// The setup engine must never be asked for a port on a STACKSPIRIT orchestrator session.
struct PanicEngine;

#[async_trait]
impl ChatEngine for PanicEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("a global/project session must never start or reuse the bundled engine");
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        panic!("a global/project session must not copy the setup model");
    }

    /// An orchestrator view reads the catalog (never the setup selection); empty here.
    fn available_models(&self) -> Vec<ChatModelView> {
        Vec::new()
    }
}

/// An engine with a verified catalog: a BYOK model listed before the free one.
struct CatalogEngine;

#[async_trait]
impl ChatEngine for CatalogEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("an orchestrator session must never start the bundled engine");
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        panic!("an orchestrator session must not copy the setup model");
    }

    fn available_models(&self) -> Vec<ChatModelView> {
        let mut byok = model();
        byok.id = "anthropic/claude".to_owned();
        byok.provider = "anthropic".to_owned();
        byok.tier = spirit_core::engine::chat::ChatModelTier::Byok;
        vec![byok, model()]
    }
}

struct SetupEngine {
    port: u16,
}

#[async_trait]
impl ChatEngine for SetupEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        Ok(self.port)
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        Some(model())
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
    /// The `/api/session` entries, newest first or in any order.
    list: Vec<Value>,
    /// A direct `/api/session` body override for malformed-shape tests.
    list_body: Option<Value>,
    list_status: u16,
    next_session: usize,
    requests: Vec<RequestRecord>,
    assistant_text: String,
    /// Emulates OpenCode 2.x: HTML on unprefixed paths, JSON under `/api`.
    api_mode: bool,
    /// Emulates an engine that 404s a message carrying a `model`/`variant` it no longer offers.
    reject_selection: bool,
    /// SSE frames served on `/event` (or `/api/event` in API mode) once a turn is posted.
    sse_frames: Option<Vec<Value>>,
    /// Holds the `/message` response so a turn stays in flight (abort tests).
    message_delay_ms: u64,
}

struct FakeServer {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeServer {
    fn new(expected_auth: Option<String>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake server");
        listener
            .set_nonblocking(true)
            .expect("set fake listener nonblocking");
        let port = listener.local_addr().expect("fake local addr").port();
        let mut sessions = HashMap::new();
        sessions.insert(
            NATIVE.to_owned(),
            vec![json!({
                "info": {"id": "msg_welcome", "role": "assistant", "sessionID": NATIVE,
                         "time": {"created": 1000}},
                "parts": [{"type": "text", "text": "Welcome back"}],
            })],
        );
        let state = Arc::new(Mutex::new(ServerState {
            expected_auth,
            sessions,
            list: vec![json!({
                "id": NATIVE,
                "title": "Mirrored",
                "time": {"created": 1000, "updated": 1000},
                "location": {"directory": WORKSPACE},
            })],
            list_body: None,
            list_status: 200,
            next_session: 1,
            requests: Vec::new(),
            assistant_text: "Hello world".to_owned(),
            api_mode: false,
            reject_selection: false,
            sse_frames: None,
            message_delay_ms: 0,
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

    fn created_sessions(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_session
            .saturating_sub(1)
    }

    fn set_api_mode(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .api_mode = true;
    }

    fn set_message_delay(&self, millis: u64) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .message_delay_ms = millis;
    }

    fn set_sse_frames(&self, frames: Vec<Value>) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sse_frames = Some(frames);
    }

    fn clear_api_mode(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .api_mode = false;
    }

    fn set_reject_selection(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reject_selection = true;
    }

    fn set_list(&self, list: Vec<Value>) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .list = list;
    }

    fn remove_session(&self, id: &str) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .remove(id);
    }

    fn add_log(&self, id: &str, messages: Vec<Value>) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .insert(id.to_owned(), messages);
    }
}

impl Drop for FakeServer {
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
    {
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.requests.push(request.clone());
    }
    let api_mode = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .api_mode;
    let mut path = path;
    let mut wrap = false;
    if api_mode && path != "/api/session" && path != "/global/health" {
        if let Some(rest) = path.strip_prefix("/api") {
            path = rest;
            wrap = true;
        } else {
            let html = b"<!doctype html><html></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                html.len()
            );
            let _ = stream.write_all(html);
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
        ("POST", "/session") => {
            let id = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let id = format!("ses_setup_{}", state.next_session);
                state.next_session = state.next_session.saturating_add(1);
                state.sessions.insert(id.clone(), Vec::new());
                id
            };
            write_json(
                &mut stream,
                200,
                &json!({"id": id, "title": "StackSpirit setup"}),
            );
        }
        ("GET", "/api/session") => {
            let (status, body) = {
                let state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (
                    state.list_status,
                    state
                        .list_body
                        .clone()
                        .unwrap_or_else(|| json!({"data": state.list})),
                )
            };
            write_json(&mut stream, status, &body);
        }
        // OpenCode 1.x lists sessions as a bare array on `/session`.
        ("GET", "/session") => {
            let list = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .list
                .clone();
            write_json(&mut stream, 200, &json!(list));
        }
        ("GET", "/event") => serve_event_stream(&mut stream, &state),

        _ => handle_session_route(
            &mut stream,
            &state,
            &request.method,
            path,
            &request.body,
            wrap,
        ),
    }
}

fn serve_event_stream(stream: &mut TcpStream, state: &Arc<Mutex<ServerState>>) {
    let frames = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sse_frames
        .clone();
    let Some(frames) = frames else {
        write_json(stream, 404, &json!({}));
        return;
    };
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let connected = json!({"type": "server.connected", "properties": {}});
    let _ = write!(stream, "data: {connected}\n\n");
    let _ = stream.flush();
    // Hold the frames until the turn is posted so they follow the user message.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        let posted = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requests
            .iter()
            .any(|request| request.method == "POST" && request.path.contains("/session/"));
        if posted {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    for frame in frames {
        if write!(stream, "data: {frame}\n\n").is_err() || stream.flush().is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    thread::sleep(Duration::from_secs(2));
}

fn handle_session_route(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    method: &str,
    path: &str,
    body: &str,
    wrap: bool,
) {
    let Some(rest) = path.strip_prefix("/session/") else {
        write_json(stream, 404, &json!({}));
        return;
    };
    if rest.ends_with("/abort") {
        write_json(stream, 200, &json!(true));
        return;
    }
    if let Some(id) = rest.strip_suffix("/prompt") {
        // OpenCode 2.x: `POST /api/session/:id/prompt` with `{ text }`.
        if method != "POST" || !wrap {
            write_json(stream, 404, &json!({}));
            return;
        }
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        if parsed.get("text").and_then(Value::as_str).is_none() {
            write_json(
                stream,
                400,
                &json!({"_tag": "InvalidRequestError", "message": "Missing key text"}),
            );
            return;
        }
        let exists = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .contains_key(id);
        if !exists {
            write_json(stream, 404, &json!({}));
            return;
        }
        write_json(stream, 200, &json!({}));
        return;
    }
    if let Some(id) = rest.strip_suffix("/message") {
        if method == "POST" && wrap {
            // The 1.x message route does not exist on a 2.x host.
            write_json(stream, 404, &json!({}));
            return;
        }
        if method == "POST" {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let Some(user_id) = parsed.get("messageID").and_then(Value::as_str) else {
                write_json(
                    stream,
                    400,
                    &json!({"name": "BadRequest", "data": {
                        "message": "Expected a string starting with \"msg\", got nothing at [\"messageID\"]",
                        "kind": "Payload",
                    }}),
                );
                return;
            };
            if !user_id.starts_with("msg") {
                write_json(
                    stream,
                    400,
                    &json!({"name": "BadRequest", "data": {
                        "message": format!("Expected a string starting with \"msg\", got \"{user_id}\" at [\"messageID\"]"),
                        "kind": "Payload",
                    }}),
                );
                return;
            }
            let user_id = user_id.to_owned();
            let reject = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reject_selection;
            if reject && (parsed.get("model").is_some() || parsed.get("variant").is_some()) {
                write_json(stream, 404, &json!({"name": "NotFoundError"}));
                return;
            }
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
            let (exists, assistant_text) = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let exists = state.sessions.contains_key(id);
                if exists {
                    let text_clone = text.clone();
                    if let Some(log) = state.sessions.get_mut(id) {
                        log.push(json!({
                            "info": {"id": user_id, "role": "user", "sessionID": id,
                                     "time": {"created": now_ms()}},
                            "parts": [{"type": "text", "text": text_clone}],
                        }));
                    }
                }
                (exists, state.assistant_text.clone())
            };
            if !exists {
                write_json(stream, 404, &json!({}));
                return;
            }
            let delay = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .message_delay_ms;
            if delay > 0 {
                thread::sleep(Duration::from_millis(delay));
            }
            if let Some(log) = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sessions
                .get_mut(id)
            {
                log.push(json!({
                    "info": {"id": "msg_assistant", "role": "assistant", "sessionID": id,
                             "time": {"created": now_ms()}},
                    "parts": [{"type": "text", "text": assistant_text}],
                }));
            }
            write_json(
                stream,
                200,
                &json!({
                    "info": {"id": "msg_assistant", "role": "assistant", "sessionID": id,
                             "time": {"created": now_ms()}},
                    "parts": [{"type": "text", "text": assistant_text}],
                }),
            );
            return;
        }
        let messages = {
            let state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.sessions.get(id).cloned()
        };
        match messages {
            Some(messages) if wrap => write_json(stream, 200, &json!({ "data": messages })),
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
        write_json(stream, 200, &json!({"id": rest, "title": "Mirrored"}));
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

fn write_stackspirit(dir: &Path, body: &str) -> PathBuf {
    let binary = dir.join("stackspirit");
    std::fs::write(&binary, format!("#!/bin/sh\n{body}\n")).expect("write fake stackspirit");
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake stackspirit");
    wait_until_executable(&binary);
    binary
}

/// A concurrent test thread can fork while the script is open for writing, so an exec right
/// after the write may fail with ETXTBSY. Probe until the kernel allows the exec, so the
/// code under test never races that window.
fn wait_until_executable(binary: &Path) {
    for _ in 0..200 {
        match std::process::Command::new(binary)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            Err(error) if error.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => return,
        }
    }
}

fn write_endpoint_stackspirit(dir: &Path, document: &Value) {
    let serialized = serde_json::to_string(document).expect("serialize endpoint");
    write_stackspirit(
        dir,
        &format!("cat <<'STACKSPIRIT_ENDPOINT_EOF'\n{serialized}\nSTACKSPIRIT_ENDPOINT_EOF"),
    );
}

/// Inherited `PATH` directories minus any that hold a host `stackspirit` or `stackspirit`, so a host
/// install cannot shadow the fake binary under test (system tool directories are kept).
fn host_path_without_engines() -> Vec<std::path::PathBuf> {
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

fn provider_with_stackspirit(
    engine: Arc<dyn ChatEngine>,
    workspace: &Path,
    stackspirit_dir: &Path,
) -> LocalChatProvider {
    LocalChatProvider::new(engine, workspace.to_path_buf()).with_endpoint_resolver(Arc::new(
        StackspiritEndpointResolver::with_path_env(path_with(stackspirit_dir)),
    ))
}

fn endpoint_document(
    name: &str,
    app: &str,
    state: &str,
    url: Option<&str>,
    native: Option<&str>,
    session_id: &str,
) -> Value {
    json!({
        "name": name,
        "app": app,
        "session_id": session_id,
        "location": "node",
        "node": "mac-studio",
        "state": state,
        "url": url,
        "native_session_id": native,
        "auth": null,
    })
}

fn with_auth(mut document: Value, credential: &str) -> Value {
    document["auth"] = json!({
        "header": "Authorization",
        "scheme": "Basic",
        "username": "opencode",
        "password": credential,
    });
    document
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

fn assert_safe_error(error: &SpiritError, forbidden: &[&str]) {
    let rendered = format!("{} {:?}", error.message, error.hint);
    for value in forbidden {
        assert!(!value.is_empty());
        assert!(
            !rendered.contains(value),
            "the typed error leaked a transport value"
        );
    }
    assert!(!rendered.contains("127.0.0.1"));
    assert!(!rendered.contains("http://"));
    assert!(!rendered.contains("Authorization"));
    assert!(!rendered.contains("Basic "));
}

fn assert_safe_view(view: &Value, forbidden: &[&str]) {
    let text = serde_json::to_string(view).unwrap_or_default();
    for value in forbidden {
        assert!(!value.is_empty());
        assert!(
            !text.contains(value),
            "a serialized chat value leaked: {text}"
        );
    }
    assert!(!text.contains("127.0.0.1"));
    assert!(!text.contains("http://"));
    assert!(!text.contains("\"url\""));
    assert!(!text.contains("\"port\""));
    assert!(!text.contains("native_session_id"));
    assert!(!text.contains("x-opencode-directory"));
}

async fn collect_until_done(
    receiver: &mut tokio::sync::broadcast::Receiver<ChatEvent>,
    timeout: Duration,
) -> Vec<ChatEvent> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut events = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out; {} events received",
            events.len()
        );
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(event)) => {
                let done = matches!(event, ChatEvent::Done { .. });
                events.push(event);
                if done {
                    return events;
                }
            }
            Ok(Err(error)) => panic!("chat event bus closed: {error}"),
            Err(_) => panic!("timed out; {} events received", events.len()),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn global_endpoint_attaches_and_sends_to_the_reported_native_session() {
    let credential = secret();
    let expected_auth = format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    );
    let server = FakeServer::new(Some(expected_auth.clone()));
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = with_auth(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            Some(NATIVE),
            HOME_SESSION,
        ),
        &credential,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    let mut receiver = provider.subscribe();

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.session, ChatSessionId::Global);
    assert_eq!(view.location, ChatSessionLocation::Local);
    assert_eq!(view.state, ChatSessionState::Ready);
    assert!(view.attached);
    assert!(view.model.is_none());
    assert_safe_view(
        &serde_json::to_value(&view).unwrap(),
        &[
            &credential,
            NATIVE,
            HOME_SESSION,
            &server.port().to_string(),
        ],
    );

    // A reattach resolves the same home session and still never creates one.
    let reattached = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(reattached.state, ChatSessionState::Ready);
    assert_eq!(server.created_sessions(), 0);

    let requests = server.requests();
    let attach = requests
        .iter()
        .find(|request| request.method == "GET" && request.path == format!("/session/{NATIVE}"))
        .expect("the endpoint's native session must be read");
    assert_eq!(
        attach.headers.get("authorization"),
        Some(&expected_auth),
        "the loopback credential must be sent"
    );
    assert!(
        !attach.headers.contains_key("x-opencode-directory"),
        "a STACKSPIRIT endpoint must not receive the app's setup workspace"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.method == "POST" && request.path == "/session"),
        "global chat must never create a native session"
    );

    let receipt = provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .unwrap();
    let events = collect_until_done(&mut receiver, Duration::from_secs(3)).await;
    let assistant = events.iter().find_map(|event| match event {
        ChatEvent::Message { message, .. } if message.role == ChatRole::Assistant => {
            Some(message.clone())
        }
        _ => None,
    });
    let assistant = assistant.expect("the final response must produce one assistant message");
    assert_eq!(assistant.joined_text(), "Hello world");
    assert_safe_view(
        &serde_json::to_value(&receipt).unwrap(),
        &[
            &credential,
            NATIVE,
            HOME_SESSION,
            &server.port().to_string(),
        ],
    );
    for event in &events {
        assert_safe_view(
            &serde_json::to_value(event).unwrap(),
            &[
                &credential,
                NATIVE,
                HOME_SESSION,
                &server.port().to_string(),
            ],
        );
    }

    let sent = server
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path.ends_with("/message"))
        .expect("the turn must use the reported native session");
    assert_eq!(sent.path, format!("/session/{NATIVE}/message"));
    assert_eq!(sent.headers.get("authorization"), Some(&expected_auth));
    assert!(!sent.headers.contains_key("x-opencode-directory"));
    let body: Value = serde_json::from_str(&sent.body).unwrap();
    assert!(
        body.get("model").is_none(),
        "the orchestrator must choose its own model"
    );
    assert_eq!(body["messageID"], receipt.message.id);

    let page = provider
        .log(
            &ChatSessionId::Global,
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 3);
    assert_safe_view(
        &serde_json::to_value(&page).unwrap(),
        &[
            &credential,
            NATIVE,
            HOME_SESSION,
            &server.port().to_string(),
        ],
    );

    // A reattach must not silently follow STACKSPIRIT to another home session log.
    let other_session = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
    let mismatched = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        other_session,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &mismatched);
    let error = provider.attach(&ChatSessionId::Global).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(error.message.contains("chat_not_mirrored"));
    assert_safe_error(
        &error,
        &[
            &credential,
            NATIVE,
            HOME_SESSION,
            other_session,
            &server.port().to_string(),
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_orchestrator_view_reports_its_harness_and_shows_no_catalog_default_model() {
    let credential = secret();
    let server = FakeServer::new(Some(format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    )));
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = with_auth(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            Some(NATIVE),
            HOME_SESSION,
        ),
        &credential,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(CatalogEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.harness.as_deref(), Some("opencode"));
    assert_eq!(view.available_models.as_ref().map(Vec::len), Some(2));
    // The orchestrator owns its model: with nothing readable the seat stays empty and the
    // catalog default is never shown in its place.
    assert_eq!(view.model, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_endpoint_uses_the_project_name_as_the_orchestrator() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "meadow",
        "opencode",
        "degraded",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&project_input("meadow")).await.unwrap();
    assert_eq!(view.session, ChatSessionId::Project("meadow".to_owned()));
    assert_eq!(view.location, ChatSessionLocation::Local);
    assert_eq!(view.state, ChatSessionState::Ready);
    assert!(view.attached);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_assistant_still_creates_and_streams_on_the_bundled_engine() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let engine = Arc::new(SetupEngine {
        port: server.port(),
    });
    let provider = LocalChatProvider::new(engine, workspace.path().to_path_buf());
    let mut receiver = provider.subscribe();

    let view = provider.start(&setup_input()).await.unwrap();
    assert_eq!(view.session, ChatSessionId::Setup);
    assert_eq!(view.location, ChatSessionLocation::Local);
    assert_eq!(view.state, ChatSessionState::Ready);
    assert!(view.attached);
    assert_eq!(view.model, Some(model()));
    assert_eq!(server.created_sessions(), 1);
    // The bundled engine is the app's own writer: no cooperative owner is invented.
    assert!(view.ownership.is_none());
    assert_eq!(view.access, ChatAccess::Owner);

    let receipt = provider
        .send(&ChatSessionId::Setup, "Hello?")
        .await
        .unwrap();
    let events = collect_until_done(&mut receiver, Duration::from_secs(3)).await;
    let assistant = events.iter().find_map(|event| match event {
        ChatEvent::Message { message, .. } if message.role == ChatRole::Assistant => {
            Some(message.clone())
        }
        _ => None,
    });
    assert_eq!(
        assistant.expect("the setup reply").joined_text(),
        "Hello world"
    );
    let create = server
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path == "/session")
        .expect("the setup assistant must create its own native session");
    assert_eq!(
        create
            .headers
            .get("x-opencode-directory")
            .map(String::as_str),
        Some(workspace.path().to_str().unwrap()),
        "the setup workspace header must remain unchanged"
    );
    assert!(receipt.accepted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn null_url_stopped_state_and_non_opencode_app_are_chat_gated() {
    let workspace = tempfile::tempdir().unwrap();

    for (label, document) in [
        (
            "null url",
            endpoint_document(
                "global",
                "opencode",
                "running",
                None,
                Some(NATIVE),
                HOME_SESSION,
            ),
        ),
        (
            "stopped",
            endpoint_document(
                "global",
                "opencode",
                "stopped",
                Some("http://127.0.0.1:1"),
                None,
                HOME_SESSION,
            ),
        ),
        (
            "other app",
            endpoint_document(
                "global",
                "claude_code",
                "running",
                Some("http://127.0.0.1:1"),
                Some(NATIVE),
                HOME_SESSION,
            ),
        ),
    ] {
        let stackspirit_dir = tempfile::tempdir().unwrap();
        write_endpoint_stackspirit(stackspirit_dir.path(), &document);
        let provider = provider_with_stackspirit(
            Arc::new(PanicEngine),
            workspace.path(),
            stackspirit_dir.path(),
        );
        let error = provider
            .start(&global_input())
            .await
            .expect_err("the endpoint must be refused");
        assert_eq!(error.code, SpiritErrorCode::Gate, "{label}");
        assert!(error.message.contains("chat_gated"), "{label}: {error}");
        assert_safe_error(&error, &[NATIVE, HOME_SESSION]);
    }
}

fn session_entry(id: &str, updated: i64, workspace: Option<&str>) -> Value {
    let mut entry = json!({
        "id": id,
        "title": "Orchestrator conversation",
        "time": {"created": updated.saturating_sub(100), "updated": updated},
    });
    if let Some(workspace) = workspace {
        entry["location"] = json!({"directory": workspace});
    }
    entry
}

fn with_workspace(mut document: Value, workspace: &str) -> Value {
    document["workspace"] = json!(workspace);
    document
}

fn no_session_creates(requests: &[RequestRecord]) -> bool {
    !requests
        .iter()
        .any(|request| request.method == "POST" && request.path == "/session")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_null_native_id_with_no_host_sessions_creates_the_first_native_session() {
    let credential = secret();
    let expected_auth = format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    );
    let server = FakeServer::new(Some(expected_auth));
    server.set_list(vec![]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = with_auth(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            None,
            HOME_SESSION,
        ),
        &credential,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let result = provider.start(&global_input()).await;
    if let Err(error) = &result {
        assert_safe_error(
            error,
            &[
                &credential,
                "ses_newest_fake",
                HOME_SESSION,
                WORKSPACE,
                &server.port().to_string(),
            ],
        );
    }
    result.expect("a running orchestrator with no native id creates its first session");
    assert_eq!(server.created_sessions(), 1);

    let requests = server.requests();
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/session"),
        "a null native id must not use the 2.x list path on a 1.x host"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path.contains("ses_newest_fake")),
        "a null native id must not read any pre-existing host session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_null_native_id_falls_back_to_the_latest_host_session() {
    let credential = secret();
    let expected_auth = format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    );
    let server = FakeServer::new(Some(expected_auth));
    server.add_log(
        "ses_newest_fake",
        vec![json!({
            "info": {"id": "msg_newest", "role": "assistant", "time": {"created": 5000}},
            "parts": [{"type": "text", "text": "The owner's existing conversation"}],
        })],
    );
    server.set_list(vec![session_entry(
        "ses_newest_fake",
        5000,
        Some(WORKSPACE),
    )]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = with_auth(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            None,
            HOME_SESSION,
        ),
        &credential,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider
        .start(&global_input())
        .await
        .expect("the live host's latest session is discovered");
    assert_eq!(view.state, ChatSessionState::Ready);
    assert!(view.attached);
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .any(|request| request.path == "/session/ses_newest_fake/message"),
        "the discovered session's log is read"
    );
    assert!(
        requests
            .iter()
            .any(|request| request.method == "GET" && request.path == "/session"),
        "the fallback lists host sessions"
    );
    assert!(
        no_session_creates(&requests),
        "discovery must never create a native session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reported_native_id_wins_and_never_lists() {
    let server = FakeServer::new(None);
    server.add_log(
        "ses_newest_fake",
        vec![json!({
            "info": {"id": "msg_newest", "role": "assistant", "time": {"created": 5000}},
            "parts": [{"type": "text", "text": "A newer session that must be ignored"}],
        })],
    );
    server.set_list(vec![
        session_entry("ses_newest_fake", 9000, Some(WORKSPACE)),
        session_entry(NATIVE, 1000, Some(WORKSPACE)),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    let requests = server.requests();
    assert!(
        !requests
            .iter()
            .any(|request| request.method == "GET" && request.path == "/api/session"),
        "a reported native id must never trigger listing"
    );
    assert!(
        requests
            .iter()
            .any(|request| request.method == "GET" && request.path == format!("/session/{NATIVE}")),
        "the reported native session must be used"
    );
    assert!(no_session_creates(&requests));
    let page = provider
        .log(
            &ChatSessionId::Global,
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].joined_text(), "Welcome back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reported_workspace_scopes_the_attach_and_log_paths() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = with_workspace(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            Some(NATIVE),
            HOME_SESSION,
        ),
        WORKSPACE,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    provider.start(&global_input()).await.unwrap();
    let requests = server.requests();
    let attach = requests
        .iter()
        .find(|request| request.method == "GET" && request.path == format!("/session/{NATIVE}"))
        .expect("the reported native session must be checked");
    assert_eq!(
        attach
            .headers
            .get("x-opencode-directory")
            .map(String::as_str),
        Some(WORKSPACE),
        "a reported workspace must scope the attach request"
    );
    let log = requests
        .iter()
        .find(|request| {
            request.method == "GET" && request.path == format!("/session/{NATIVE}/message")
        })
        .expect("the reported native session log must be read");
    assert_eq!(
        log.headers.get("x-opencode-directory").map(String::as_str),
        Some(WORKSPACE),
        "a reported workspace must scope the log request"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/session/ses_other_fake"),
        "no other workspace's session may be read"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/session"),
        "a reported native id must never list host sessions"
    );
    assert!(no_session_creates(&requests));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_home_session_is_chat_not_mirrored() {
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some("http://127.0.0.1:1"),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let resolver = StackspiritEndpointResolver::with_path_env(path_with(stackspirit_dir.path()));
    let error = resolver
        .resolve("global", Some("01ARZ3NDEKTSV4RRFFQ69G5FAW"))
        .await
        .unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(error.message.contains("chat_not_mirrored"));
    assert_safe_error(
        &error,
        &[NATIVE, HOME_SESSION, "01ARZ3NDEKTSV4RRFFQ69G5FAW"],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_failure_and_the_installed_040_shape_are_chat_not_configured() {
    let workspace = tempfile::tempdir().unwrap();

    for (label, script) in [
        (
            "unrecognized subcommand",
            "printf '%s\\n' 'error: unrecognized subcommand orchestrator' >&2\nexit 2",
        ),
        (
            "not enrolled",
            "printf '%s\\n' 'error: the local agent is not enrolled' >&2\nexit 3",
        ),
        (
            "command failed",
            "printf '%s\\n' 'error: the local agent failed' >&2\nexit 1",
        ),
    ] {
        let stackspirit_dir = tempfile::tempdir().unwrap();
        write_stackspirit(stackspirit_dir.path(), script);
        let provider = provider_with_stackspirit(
            Arc::new(PanicEngine),
            workspace.path(),
            stackspirit_dir.path(),
        );
        let error = provider.start(&global_input()).await.unwrap_err();
        assert_eq!(error.code, SpiritErrorCode::Gate, "{label}");
        assert!(error.message.contains("chat_not_configured"), "{label}");
        assert!(!error.message.contains("unrecognized subcommand"));
        assert!(!error.message.contains("not enrolled"));
        assert_safe_error(&error, &[]);
    }

    // A missing executable takes the same typed path.
    let empty = tempfile::tempdir().unwrap();
    let provider = provider_with_stackspirit(Arc::new(PanicEngine), workspace.path(), empty.path());
    let error = provider.start(&global_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(error.message.contains("chat_not_configured"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_resolver_child_environment_has_no_inherited_secrets() {
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let env_out = stackspirit_dir.path().join("child-env.txt");
    let args_out = stackspirit_dir.path().join("child-args.txt");
    write_stackspirit(
        stackspirit_dir.path(),
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\nenv | sort > '{}'\nprintf '%s\\n' '{{\"name\":\"global\",\"app\":\"opencode\",\"session_id\":\"{HOME_SESSION}\",\"location\":\"node\",\"node\":null,\"state\":\"running\",\"url\":\"http://127.0.0.1:1\",\"native_session_id\":\"{NATIVE}\",\"auth\":null}}'",
            args_out.display(),
            env_out.display()
        ),
    );
    let resolver = StackspiritEndpointResolver::with_path_env(path_with(stackspirit_dir.path()));
    let resolved = resolver.resolve("global", None).await.unwrap();
    let debug = format!("{resolved:?}");
    assert!(!debug.contains("127.0.0.1"));
    assert!(!debug.contains(NATIVE));
    assert!(!debug.contains(HOME_SESSION));

    let args = std::fs::read_to_string(&args_out).expect("the fake stackspirit argv");
    let argv: Vec<&str> = args.lines().collect();
    assert_eq!(
        argv,
        vec!["agent", "orchestrator", "endpoint", "global", "--json"],
        "the resolver must use argv only"
    );

    let environment = std::fs::read_to_string(&env_out).expect("the fake stackspirit env dump");
    assert!(
        environment.contains("PATH="),
        "the child needs PATH to find STACKSPIRIT"
    );
    assert!(
        environment.contains("HOME="),
        "the child needs HOME to find the agent state"
    );
    for inherited in [
        "CARGO_MANIFEST_DIR=",
        "OPENCODE_AUTH_CONTENT=",
        "OPENAI_API_KEY=",
        "ANTHROPIC_API_KEY=",
        "STACKSPIRIT_TOKEN=",
    ] {
        assert!(
            !environment.contains(inherited),
            "the child inherited a non-allow-listed variable: {inherited}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_and_setup_server_gates_are_unchanged() {
    let workspace = tempfile::tempdir().unwrap();
    let server = FakeServer::new(None);
    let engine = Arc::new(SetupEngine {
        port: server.port(),
    });
    let provider = LocalChatProvider::new(engine, workspace.path().to_path_buf());

    let server_global = ChatStartInput {
        session: ChatSessionId::Global,
        project: None,
        location: ChatSessionLocation::Server,
        resume: None,
    };
    let error = provider.start(&server_global).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(error.message.contains("chat_gated"));

    let setup_server = ChatStartInput {
        session: ChatSessionId::Setup,
        project: None,
        location: ChatSessionLocation::Server,
        resume: None,
    };
    let error = provider.start(&setup_server).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(error.message.contains("chat_gated"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_2x_api_prefix_is_detected_and_applied_to_every_call() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    let mut receiver = provider.subscribe();

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    // The `{"data": [...]}` envelope is unwrapped into the real log.
    let page = provider
        .log(
            &ChatSessionId::Global,
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].joined_text(), "Welcome back");

    provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .unwrap();
    let _ = collect_until_done(&mut receiver, Duration::from_secs(5)).await;
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.as_str() == "/api/session")
            .count(),
        1,
        "the API-prefix probe is the only allowed session-list read: {paths:?}"
    );
    assert!(
        paths.contains(&format!("/api/session/{NATIVE}/prompt")),
        "{paths:?}"
    );
    assert!(
        !paths.iter().any(|path| path.starts_with("/session/")),
        "no unprefixed JSON call may reach a 2.x host: {paths:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v2_send_uses_the_prompt_route_with_text_and_never_patches_a_model() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();

    let receipt = provider
        .send_turn(&ChatSessionId::Global, "hello", Some("high"), &[])
        .await
        .unwrap();
    let _ = collect_until_done(&mut receiver, Duration::from_secs(5)).await;

    let requests = server.requests();
    let sent = requests
        .iter()
        .find(|request| request.method == "POST" && request.path.ends_with("/prompt"))
        .expect("a 2.x turn must use the prompt route");
    assert_eq!(sent.path, format!("/api/session/{NATIVE}/prompt"));
    let body: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["text"], "hello");
    assert_eq!(body["id"], receipt.message.id);
    assert!(body.get("parts").is_none());
    assert!(body.get("model").is_none());
    assert!(body.get("variant").is_none());
    assert!(
        !requests
            .iter()
            .any(|request| request.method == "PATCH" || request.method == "PUT"),
        "a send must not apply a model"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path.ends_with("/message") && request.method == "POST"),
        "the 1.x message route must not be used on a 2.x host"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_model_change_on_an_orchestrator_is_still_gated() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    provider.start(&global_input()).await.unwrap();
    let error = provider
        .set_model(&ChatSessionId::Global, "opencode/some-model")
        .await
        .unwrap_err();
    assert!(error.message.contains("chat_model_gated"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_ownership_is_display_only_and_maps_to_the_view() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let mut document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    document["owner"] = json!({
        "kind": "opencode",
        "label": "Mac Studio",
        "holder": "the other window",
        "node": "mac-studio",
        "mode": "cooperative",
        "state": "attached",
        "activity": "thinking",
        "surface_id": "surf_private_identity",
        "session_id": "ses_private_mirror",
        "epoch": 42,
        "lease_expires_at": "2031-02-03T04:05:06.000Z",
        "lease": {"token": "lease_private_token"},
    });
    document["access"] = json!("read_only");
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.access, ChatAccess::ReadOnly);
    let ownership = view.ownership.clone().expect("the owner is reported");
    assert_eq!(
        ownership,
        ChatOwnershipView {
            kind: "opencode".to_owned(),
            label: Some("Mac Studio".to_owned()),
            holder: Some("the other window".to_owned()),
            node: Some("mac-studio".to_owned()),
            mode: Some("cooperative".to_owned()),
            state: Some("attached".to_owned()),
            activity: Some("thinking".to_owned()),
        }
    );

    let value = serde_json::to_value(&view).unwrap();
    let owner = value["ownership"]
        .as_object()
        .expect("ownership serializes as an object");
    let mut keys: Vec<&str> = owner.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "activity", "holder", "kind", "label", "mode", "node", "state"
        ]
    );
    let text = serde_json::to_string(&value).unwrap();
    for forbidden in [
        "surface_id",
        "surf_private_identity",
        "ses_private_mirror",
        "epoch",
        "lease",
        "lease_private_token",
        "2031-02-03",
    ] {
        assert!(!text.contains(forbidden), "the view leaked {forbidden}");
    }
    assert_safe_view(&value, &[NATIVE, HOME_SESSION, &server.port().to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_endpoint_without_ownership_metadata_is_read_only() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&global_input()).await.unwrap();
    assert!(view.ownership.is_none());
    assert_eq!(view.access, ChatAccess::ReadOnly);
    let value = serde_json::to_value(&view).unwrap();
    assert!(value.get("ownership").is_none());
    assert_eq!(value["access"], "read_only");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_owner_kind_does_not_fail_the_endpoint_document() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    let mut document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    document["owner"] = json!({"kind": "hologram", "label": "Future surface"});
    document["access"] = json!("owner");
    write_endpoint_stackspirit(stackspirit_dir.path(), &document);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );

    let view = provider.start(&global_input()).await.unwrap();
    let ownership = view.ownership.expect("an unknown kind is still displayed");
    assert_eq!(ownership.kind, "hologram");
    assert_eq!(ownership.label.as_deref(), Some("Future surface"));
    assert_eq!(view.access, ChatAccess::Owner);
}

// ---- ss-248: adopt a recreated native session and render history from the home mirror ----

const RECREATED: &str = "ses_recreated_fake_2";

/// A fake `stackspirit` that serves `endpoint.json` for endpoint reads and `tail.json` for
/// `session tail`, so a test can change either between calls.
fn write_dynamic_stackspirit(dir: &Path) {
    write_stackspirit(
        dir,
        &format!(
            "case \"$*\" in\n*\"session tail\"*) cat '{tail}' ;;\n*) cat '{endpoint}' ;;\nesac",
            tail = dir.join("tail.json").display(),
            endpoint = dir.join("endpoint.json").display(),
        ),
    );
}

fn set_endpoint(dir: &Path, document: &Value) {
    std::fs::write(
        dir.join("endpoint.json"),
        serde_json::to_string(document).unwrap(),
    )
    .unwrap();
}

fn set_tail(dir: &Path, events: &[(&str, &str)]) {
    set_tail_at(dir, events, "2026-11-30T10:00:00.000Z");
}

fn set_tail_at(dir: &Path, events: &[(&str, &str)], ts: &str) {
    let rows: Vec<Value> = events
        .iter()
        .enumerate()
        .map(|(index, (kind, text))| {
            json!({"seq": index + 1, "type": kind, "ts": ts,
                   "payload": {"text": text}})
        })
        .collect();
    std::fs::write(
        dir.join("tail.json"),
        serde_json::to_string(&json!({ "events": rows })).unwrap(),
    )
    .unwrap();
}

fn live_message(id: &str, role: &str, text: &str, created: i64) -> Value {
    json!({
        "info": {"id": id, "role": role, "time": {"created": created}},
        "parts": [{"type": "text", "text": text}],
    })
}

async fn global_log_texts(provider: &LocalChatProvider) -> Vec<String> {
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
async fn a_recreated_native_session_is_adopted_and_prior_turns_still_render() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    write_dynamic_stackspirit(stackspirit_dir.path());
    let document = |native: &str| {
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            Some(native),
            HOME_SESSION,
        )
    };
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(document(NATIVE), &secret()),
    );
    set_tail(
        stackspirit_dir.path(),
        &[
            ("user.message", "first question"),
            ("assistant.message", "first answer"),
        ],
    );
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();

    // The app server is recreated: the old native session is gone, a new empty one exists.
    server.remove_session(NATIVE);
    server.add_log(RECREATED, Vec::new());
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(document(RECREATED), &secret()),
    );

    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .expect("a live orchestrator is adopted, not declared lost");
    collect_until_done(&mut receiver, Duration::from_secs(3)).await;
    // The node's bridge mirrors the completed turn into the home meanwhile.
    let now = spirit_core::time::Timestamp::now()
        .minus_secs(120)
        .to_string();
    set_tail_at(
        stackspirit_dir.path(),
        &[
            ("user.message", "first question"),
            ("assistant.message", "first answer"),
            ("user.message", "hello"),
            ("assistant.message", "Hello world"),
        ],
        &now,
    );

    let requests = server.requests();
    assert!(
        requests
            .iter()
            .any(|r| r.method == "POST" && r.path == format!("/session/{RECREATED}/message")),
        "the turn goes to the adopted native session"
    );
    let texts = global_log_texts(&provider).await;
    assert_eq!(
        texts,
        ["first question", "first answer", "hello", "Hello world"]
    );
    assert_eq!(
        server.created_sessions(),
        0,
        "adoption never creates a session"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_orchestrator_with_no_live_session_is_still_session_lost() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    write_dynamic_stackspirit(stackspirit_dir.path());
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(
            endpoint_document(
                "global",
                "opencode",
                "running",
                Some(&url),
                Some(NATIVE),
                HOME_SESSION,
            ),
            &secret(),
        ),
    );
    set_tail(stackspirit_dir.path(), &[]);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    provider.start(&global_input()).await.unwrap();

    server.remove_session(NATIVE);
    set_endpoint(
        stackspirit_dir.path(),
        &endpoint_document("global", "opencode", "stopped", None, None, HOME_SESSION),
    );
    let error = provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap_err();
    assert!(error.message.contains("session_lost"), "{}", error.message);

    // A running orchestrator with no native id and no host sessions creates its first session.
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(
            endpoint_document(
                "global",
                "opencode",
                "running",
                Some(&url),
                None,
                HOME_SESSION,
            ),
            &secret(),
        ),
    );
    server.set_list(Vec::new());
    let before = server.created_sessions();
    provider
        .attach(&ChatSessionId::Global)
        .await
        .expect("a running orchestrator with no native id creates its first session");
    assert_eq!(server.created_sessions(), before + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mirrored_log_and_the_live_log_merge_without_duplicates() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    write_dynamic_stackspirit(stackspirit_dir.path());
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(
            endpoint_document(
                "global",
                "opencode",
                "running",
                Some(&url),
                Some(NATIVE),
                HOME_SESSION,
            ),
            &secret(),
        ),
    );
    // The mirror holds two full turns; the live log only the newest one.
    set_tail(
        stackspirit_dir.path(),
        &[
            ("user.message", "old question"),
            ("assistant.message", "old answer"),
            ("user.message", "new question"),
            ("assistant.message", "new answer"),
        ],
    );
    server.add_log(
        NATIVE,
        vec![
            live_message("msg_u2", "user", "new question", 1_796_032_803_000),
            live_message("msg_a2", "assistant", "new answer", 1_796_032_804_000),
        ],
    );
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    provider.start(&global_input()).await.unwrap();
    let expected = ["old question", "old answer", "new question", "new answer"];
    assert_eq!(global_log_texts(&provider).await, expected);
    // A reattach and a second read stay duplicate free.
    provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(global_log_texts(&provider).await, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_orchestrator_send_carries_no_variant_so_no_selection_retry_is_needed() {
    let server = FakeServer::new(None);
    server.set_reject_selection();
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    write_dynamic_stackspirit(stackspirit_dir.path());
    set_endpoint(
        stackspirit_dir.path(),
        &with_auth(
            endpoint_document(
                "global",
                "opencode",
                "running",
                Some(&url),
                Some(NATIVE),
                HOME_SESSION,
            ),
            &secret(),
        ),
    );
    set_tail(stackspirit_dir.path(), &[]);
    let provider = provider_with_stackspirit(
        Arc::new(PanicEngine),
        workspace.path(),
        stackspirit_dir.path(),
    );
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send_turn(&ChatSessionId::Global, "hello", Some("medium"), &[])
        .await
        .expect("send is accepted");
    collect_until_done(&mut receiver, Duration::from_secs(3)).await;
    let posts: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == format!("/session/{NATIVE}/message"))
        .collect();
    assert_eq!(
        posts.len(),
        1,
        "the orchestrator owns its effort: one clean POST"
    );
    assert!(!posts[0].body.contains("variant"));
    assert!(!posts[0].body.contains("model"));
    let view = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert!(view.error.is_none(), "{:?}", view.error);
}

fn v2_user(id: &str, text: &str, created: i64) -> Value {
    json!({"type": "user", "id": id, "text": text, "time": {"created": created}})
}

fn v2_assistant(id: &str, model: &str, provider: &str, created: i64) -> Value {
    json!({
        "type": "assistant", "id": id, "agent": "build",
        "model": {"id": model, "providerID": provider, "variant": "medium"},
        "content": [], "time": {"created": created},
    })
}

async fn v2_global_provider(
    server: &FakeServer,
    workspace: &Path,
    stackspirit_dir: &Path,
) -> LocalChatProvider {
    let url = format!("http://127.0.0.1:{}", server.port());
    let document = endpoint_document(
        "global",
        "opencode",
        "running",
        Some(&url),
        Some(NATIVE),
        HOME_SESSION,
    );
    write_endpoint_stackspirit(stackspirit_dir, &document);
    provider_with_stackspirit(Arc::new(CatalogEngine), workspace, stackspirit_dir)
        .with_stream_support(StreamSupport::Pinned)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v2_turn_that_finished_with_an_error_is_a_typed_error_item_not_a_silent_reply() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    let mut failed = v2_assistant("msg_fail", "google/gemini-4-neon", "openrouter", 3000);
    failed["finish"] = json!("error");
    failed["error"] = json!({
        "type": "provider.quota",
        "message": "This request's maximum cost exceeds your available credits",
    });
    server.add_log(NATIVE, vec![v2_user("msg_user", "hello", 2000), failed]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    provider.start(&global_input()).await.unwrap();

    let page = provider
        .log(
            &ChatSessionId::Global,
            &ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    let error = page
        .messages
        .iter()
        .find(|message| message.id == "msg_fail")
        .and_then(|message| message.error.clone())
        .expect("the failed turn must carry a typed error");
    assert_eq!(error.kind, "provider.quota");
    let model = error.model.expect("the error names the model");
    assert_eq!(model.provider, "openrouter");
    assert_eq!(model.id, "google/gemini-4-neon");
    let wire = serde_json::to_string(&page.messages).unwrap();
    assert!(
        !wire.contains("maximum cost"),
        "raw provider text must not reach the view"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_seat_shows_the_sessions_last_model_on_the_first_render_and_stays_stable() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    server.add_log(
        NATIVE,
        vec![
            v2_user("msg_1", "hi", 1000),
            v2_assistant("msg_2", "google/gemini-4-carbon", "openrouter", 2000),
            json!({
                "type": "model-switched", "id": "msg_3", "time": {"created": 3000},
                "model": {"id": "deepseek-flash", "providerID": "deepseek"},
            }),
            v2_assistant("msg_4", "google/gemini-4-neon", "openrouter", 4000),
        ],
    );
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;

    let first = provider.start(&global_input()).await.unwrap();
    let seat = first
        .model
        .expect("the first render carries the session model");
    assert_eq!(seat.provider, "openrouter");
    assert!(seat.id.ends_with("google/gemini-4-neon"), "{}", seat.id);

    // Re-attaching (returning to the chat) keeps the same seat.
    let again = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(again.model.map(|model| model.id), Some(seat.id));
}

fn delta_frames() -> Vec<Value> {
    vec![
        json!({"type": "message.updated", "properties": {"info": {
            "id": "msg_stream", "role": "assistant", "sessionID": NATIVE,
            "time": {"created": now_ms()},
        }}}),
        json!({"type": "message.part.updated", "properties": {"part": {
            "id": "prt_s1", "messageID": "msg_stream", "sessionID": NATIVE,
            "type": "text", "text": "Streamed reply",
        }}}),
        json!({"type": "session.idle", "properties": {"sessionID": NATIVE}}),
    ]
}

fn event_paths(server: &FakeServer) -> Vec<String> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/event"))
        .map(|request| request.path)
        .collect()
}

/// Collects bus events until one serializes to something containing `needle`.
async fn events_until_contains(
    receiver: &mut tokio::sync::broadcast::Receiver<ChatEvent>,
    needle: &str,
) -> Vec<ChatEvent> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut events = Vec::new();
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, receiver.recv()).await {
        let hit = serde_json::to_string(&event)
            .unwrap_or_default()
            .contains(needle);
        events.push(event);
        if hit {
            break;
        }
    }
    events
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pump_attaches_to_api_event_on_a_v2_host_and_streams_the_reply() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    server.set_sse_frames(delta_frames());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let events = events_until_contains(&mut receiver, "Streamed reply").await;
    let wire = serde_json::to_string(&events).unwrap_or_default();
    assert!(
        wire.contains("Streamed reply"),
        "the delta must stream live"
    );
    let paths = event_paths(&server);
    assert!(paths.contains(&"/api/event".to_owned()), "{paths:?}");
    assert!(!paths.contains(&"/event".to_owned()), "{paths:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pump_attaches_to_event_on_a_v1_host() {
    let server = FakeServer::new(None);
    server.set_sse_frames(delta_frames());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let events = events_until_contains(&mut receiver, "Streamed reply").await;
    let wire = serde_json::to_string(&events).unwrap_or_default();
    assert!(wire.contains("Streamed reply"));
    let paths = event_paths(&server);
    assert!(paths.iter().all(|path| path == "/event"), "{paths:?}");
    assert!(!paths.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn html_on_the_first_event_path_is_retried_once_on_the_other_prefix() {
    let server = FakeServer::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    // Detected as 1.x, then the host starts answering like 2.x: `/event` is now HTML.
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    provider.start(&global_input()).await.unwrap();
    server.set_api_mode();
    server.set_sse_frames(delta_frames());
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline
        && !event_paths(&server).contains(&"/api/event".to_owned())
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let paths = event_paths(&server);
    let html = paths.iter().position(|path| path == "/event");
    let api = paths.iter().position(|path| path == "/api/event");
    assert!(
        matches!((html, api), (Some(first), Some(second)) if first < second),
        "{paths:?}"
    );
    server.clear_api_mode();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_turn_ends_the_working_state_and_never_leaks_raw_provider_text() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    server.set_sse_frames(vec![
        json!({"type": "message.updated", "properties": {"info": {
            "id": "msg_err", "role": "assistant", "sessionID": NATIVE,
            "time": {"created": now_ms()},
            "finish": "error",
            "error": {"type": "provider.quota", "message": "raw provider text"},
        }}}),
        json!({"type": "session.idle", "properties": {"sessionID": NATIVE}}),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    // The turn must end: the working state clears and an error is published, with the
    // raw provider text never on the wire (the typed card itself is covered by the
    // log-read test above).
    let mut events = events_until_contains(&mut receiver, "\"kind\":\"error\"").await;
    // The error event is published before the session view that clears the working
    // state, so keep reading until that view arrives.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !matches!(
        events.last(),
        Some(ChatEvent::Session { session, .. }) if session.state != ChatSessionState::Streaming
    ) {
        match tokio::time::timeout_at(deadline, receiver.recv()).await {
            Ok(Ok(event)) => events.push(event),
            _ => break,
        }
    }
    let wire = serde_json::to_string(&events).unwrap_or_default();
    assert!(wire.contains("\"kind\":\"error\""), "{wire}");
    assert!(!wire.contains("raw provider text"));
    let last_state = events.iter().rev().find_map(|event| match event {
        ChatEvent::Session { session, .. } => Some(session.state),
        _ => None,
    });
    assert_ne!(last_state, Some(ChatSessionState::Streaming));
}

/// One OpenCode 2.x event envelope: `{id, created, type, location, data}`.
fn v2_frame(kind: &str, data: Value) -> Value {
    json!({"id": "evt_1", "created": now_ms(), "type": kind, "location": {}, "data": data})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v2_events_stream_a_reply_live_and_update_the_seat_without_a_reload() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    server.set_sse_frames(vec![
        v2_frame("skill.updated", json!({})),
        v2_frame(
            "session.execution.started",
            json!({"sessionID": NATIVE}),
        ),
        v2_frame(
            "session.model.selected",
            json!({"sessionID": NATIVE, "model": {"id": "live-seat-model", "providerID": "openrouter"}}),
        ),
        v2_frame(
            "session.step.started",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_v2"}),
        ),
        v2_frame(
            "session.text.delta",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_v2", "ordinal": 0, "delta": "Live "}),
        ),
        v2_frame(
            "session.text.delta",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_v2", "ordinal": 0, "delta": "answer"}),
        ),
        v2_frame(
            "session.text.ended",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_v2", "ordinal": 0, "text": "Live answer"}),
        ),
        v2_frame("session.idle", json!({"sessionID": NATIVE})),
        v2_frame("session.execution.succeeded", json!({"sessionID": NATIVE})),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut events = Vec::new();
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, receiver.recv()).await {
        let done = matches!(&event, ChatEvent::Done { message_id, .. } if message_id == "msg_v2");
        events.push(event);
        if done {
            break;
        }
    }
    assert!(
        matches!(events.last(), Some(ChatEvent::Done { message_id, .. }) if message_id == "msg_v2"),
        "session.idle must end the turn on the streamed message: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ChatEvent::Message { message, .. }
            if message.id == "msg_v2" && message.streaming)),
        "a streaming assistant message must appear: {events:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ChatEvent::Delta {
                message_id, text, ..
            } if message_id == "msg_v2" => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        text, "Live answer",
        "deltas append once; text.ended adds nothing"
    );
    let wire = serde_json::to_string(&events).unwrap_or_default();
    assert!(
        wire.contains("live-seat-model"),
        "the seat must update from session.model.selected: {wire}"
    );
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert!(
        !paths.contains(&"/api/session/status".to_owned()),
        "2.x answers 400 on /session/status: {paths:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v2_provider_quota_failure_renders_the_typed_error_card() {
    let server = FakeServer::new(None);
    server.set_api_mode();
    server.set_sse_frames(vec![
        v2_frame(
            "session.step.started",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_quota"}),
        ),
        v2_frame(
            "session.step.failed",
            json!({"sessionID": NATIVE, "assistantMessageID": "msg_quota",
                   "error": {"type": "provider.quota", "message": "raw provider text", "status": 429}}),
        ),
        v2_frame("session.idle", json!({"sessionID": NATIVE})),
    ]);
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let provider = v2_global_provider(&server, workspace.path(), stackspirit_dir.path()).await;
    let mut receiver = provider.subscribe();
    provider.start(&global_input()).await.unwrap();
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let events = events_until_contains(&mut receiver, "provider.quota").await;
    let card = events.iter().find_map(|event| match event {
        ChatEvent::Message { message, .. } if message.id == "msg_quota" => message.error.clone(),
        _ => None,
    });
    assert_eq!(
        card.map(|error| error.kind),
        Some("provider.quota".to_owned())
    );
    let wire = serde_json::to_string(&events).unwrap_or_default();
    assert!(!wire.contains("raw provider text"), "{wire}");
}

// ---- ss-286: mirrored_history asks for --limit and falls back for an older Home CLI ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mirrored_history_retries_without_limit_when_the_home_cli_rejects_it() {
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let rows = json!([
        {"seq": 1, "type": "user.message", "ts": "2026-11-30T10:00:00.000Z",
         "payload": {"text": "antigravity question"}},
        {"seq": 2, "type": "assistant.message", "ts": "2026-11-30T10:00:01.000Z",
         "payload": {"text": "antigravity answer"}},
    ]);
    std::fs::write(stackspirit_dir.path().join("tail.json"), rows.to_string()).unwrap();
    // An older CLI: `--limit` is an unexpected argument (exit 2); the plain tail works.
    write_stackspirit(
        stackspirit_dir.path(),
        &format!(
            "case \"$*\" in\n*\"--limit\"*) exit 2 ;;\n*\"session tail\"*) cat '{}' ;;\nesac",
            stackspirit_dir.path().join("tail.json").display()
        ),
    );
    let resolver = StackspiritEndpointResolver::with_path_env(path_with(stackspirit_dir.path()));
    let history = resolver.mirrored_history(HOME_SESSION).await;
    let texts: Vec<&str> = history.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["antigravity question", "antigravity answer"]);

    // A Home that accepts `--limit` is asked with it exactly once.
    write_stackspirit(
        stackspirit_dir.path(),
        &format!(
            "echo \"$*\" >> '{log}'\ncat '{tail}'",
            log = stackspirit_dir.path().join("calls.log").display(),
            tail = stackspirit_dir.path().join("tail.json").display()
        ),
    );
    assert_eq!(resolver.mirrored_history(HOME_SESSION).await.len(), 2);
    let calls = std::fs::read_to_string(stackspirit_dir.path().join("calls.log")).unwrap();
    // `write_stackspirit` probes the script once with no arguments; only real calls name a session.
    let real = calls
        .lines()
        .filter(|line| line.contains("session tail"))
        .count();
    assert_eq!(real, 1, "{calls}");
    assert!(calls.contains("session tail"), "{calls}");
    assert!(calls.contains("--limit 200"), "{calls}");

    // A hard failure is not retried and yields no history.
    write_stackspirit(stackspirit_dir.path(), "exit 1");
    assert!(resolver.mirrored_history(HOME_SESSION).await.is_empty());
}

// ---- Home chat over the unified loopback bridge (ss-342) ----

const BRIDGE_TOKEN: &str = "bridge-token-placeholder";
/// A Home-side port nothing listens on: only the bridge may map it.
const HOME_REMOTE_PORT: u16 = 1;

/// A bridge fake: maps the Home port onto the fake server and counts attach calls.
struct FakeBridge {
    local_port: u16,
    fail: Mutex<Option<HomeBridgeError>>,
    attaches: Mutex<Vec<u16>>,
}

impl FakeBridge {
    fn new(local_port: u16) -> Arc<Self> {
        Arc::new(Self {
            local_port,
            fail: Mutex::new(None),
            attaches: Mutex::new(Vec::new()),
        })
    }

    fn set_fail(&self, reason: Option<HomeBridgeError>) {
        *self.fail.lock().unwrap() = reason;
    }

    fn attach_count(&self) -> usize {
        self.attaches.lock().unwrap().len()
    }
}

impl HomeBridgeAttach for FakeBridge {
    fn attach(&self, remote_port: u16) -> Result<HomeBridgeEndpoint, HomeBridgeError> {
        self.attaches.lock().unwrap().push(remote_port);
        if let Some(reason) = *self.fail.lock().unwrap() {
            return Err(reason);
        }
        Ok(HomeBridgeEndpoint {
            local_port: self.local_port,
            token: BRIDGE_TOKEN.to_owned().into(),
        })
    }
}

fn home_document(credential: &str) -> Value {
    let mut document = with_auth(
        endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&format!("http://127.0.0.1:{HOME_REMOTE_PORT}")),
            Some(NATIVE),
            HOME_SESSION,
        ),
        credential,
    );
    document["location"] = json!("home");
    document["node"] = Value::Null;
    document
}

fn home_provider(
    stackspirit_dir: &Path,
    workspace: &Path,
    bridge: &Arc<FakeBridge>,
) -> LocalChatProvider {
    let bridge: Arc<dyn HomeBridgeAttach> = Arc::clone(bridge) as Arc<dyn HomeBridgeAttach>;
    provider_with_stackspirit(Arc::new(PanicEngine), workspace, stackspirit_dir)
        .with_stream_support(StreamSupport::Pinned)
        .with_home_bridge(bridge)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_chat_attaches_streams_and_sends_only_through_the_bridge() {
    let credential = secret();
    let expected_auth = format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    );
    let server = FakeServer::new(Some(expected_auth.clone()));
    server.set_sse_frames(delta_frames());
    let bridge = FakeBridge::new(server.port());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    write_endpoint_stackspirit(stackspirit_dir.path(), &home_document(&credential));
    let provider = home_provider(stackspirit_dir.path(), workspace.path(), &bridge);
    let mut receiver = provider.subscribe();

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let events = events_until_contains(&mut receiver, "Streamed reply").await;
    let wire = serde_json::to_string(&events).unwrap();
    assert!(
        wire.contains("Streamed reply"),
        "SSE must stream through the bridge"
    );
    assert_safe_view(
        &serde_json::to_value(&view).unwrap(),
        &[
            &credential,
            BRIDGE_TOKEN,
            NATIVE,
            HOME_SESSION,
            &server.port().to_string(),
        ],
    );
    assert!(!wire.contains(BRIDGE_TOKEN) && !wire.contains(&server.port().to_string()));

    let requests = server.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(
            request
                .headers
                .get("x-stackspirit-bridge-token")
                .map(String::as_str),
            Some(BRIDGE_TOKEN),
            "every Home request, including SSE, carries the bridge token: {}",
            request.path
        );
        assert_eq!(request.headers.get("authorization"), Some(&expected_auth));
    }
    assert!(requests.iter().any(|r| r.path.ends_with("/event")));
    assert!(
        bridge
            .attaches
            .lock()
            .unwrap()
            .iter()
            .all(|port| *port == HOME_REMOTE_PORT)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_chat_without_a_bridge_stays_direct_and_node_endpoints_are_never_bridged() {
    let server = FakeServer::new(None);
    let bridge = FakeBridge::new(server.port());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{}", server.port());
    write_endpoint_stackspirit(
        stackspirit_dir.path(),
        &endpoint_document(
            "global",
            "opencode",
            "running",
            Some(&url),
            Some(NATIVE),
            HOME_SESSION,
        ),
    );
    let provider = home_provider(stackspirit_dir.path(), workspace.path(), &bridge);
    provider.start(&global_input()).await.unwrap();
    assert_eq!(
        bridge.attach_count(),
        0,
        "a node-hosted endpoint is reached directly"
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.headers.contains_key("x-stackspirit-bridge-token"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_home_is_a_typed_gate_and_never_falls_back_to_the_local_engine() {
    let credential = secret();
    let server = FakeServer::new(None);
    let bridge = FakeBridge::new(server.port());
    bridge.set_fail(Some(HomeBridgeError::Unreachable));
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    write_endpoint_stackspirit(stackspirit_dir.path(), &home_document(&credential));
    // `PanicEngine` aborts the test if the bundled engine is ever touched.
    let provider = home_provider(stackspirit_dir.path(), workspace.path(), &bridge);

    let error = provider.start(&global_input()).await.unwrap_err();
    assert_eq!(error.code, SpiritErrorCode::Gate);
    assert!(
        error.message.contains("chat_home_unreachable"),
        "{}",
        error.message
    );
    assert_safe_error(&error, &[&credential, BRIDGE_TOKEN, NATIVE, HOME_SESSION]);
    assert!(
        server.requests().is_empty(),
        "nothing is dialed when the bridge is down"
    );

    for reason in [HomeBridgeError::NotConnected, HomeBridgeError::Refused] {
        bridge.set_fail(Some(reason));
        let error = provider.start(&global_input()).await.unwrap_err();
        assert!(error.message.contains("chat_home_unreachable"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_chat_reattaches_after_the_bridge_recovers_without_duplicating_state() {
    let credential = secret();
    let server = FakeServer::new(None);
    let bridge = FakeBridge::new(server.port());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    write_endpoint_stackspirit(stackspirit_dir.path(), &home_document(&credential));
    let provider = home_provider(stackspirit_dir.path(), workspace.path(), &bridge);

    bridge.set_fail(Some(HomeBridgeError::Unreachable));
    assert!(provider.start(&global_input()).await.is_err());
    // Laptop wake: the bridge redials and the next attach succeeds.
    bridge.set_fail(None);
    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    // Catch-up comes from the Home log, not a new session.
    assert_eq!(server.created_sessions(), 0);
    let reattached = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(reattached.state, ChatSessionState::Ready);
    assert!(
        bridge.attach_count() >= 3,
        "every re-attach asks the bridge again"
    );
    let log = provider
        .log(&ChatSessionId::Global, &ChatLogQuery::default())
        .await
        .unwrap();
    assert!(
        log.messages
            .iter()
            .any(|m| m.text.iter().any(|t| t.contains("Welcome back")))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_chat_sends_images_and_aborts_a_running_turn_through_the_bridge() {
    let credential = secret();
    let server = FakeServer::new(None);
    let bridge = FakeBridge::new(server.port());
    let workspace = tempfile::tempdir().unwrap();
    let stackspirit_dir = tempfile::tempdir().unwrap();
    write_endpoint_stackspirit(stackspirit_dir.path(), &home_document(&credential));
    server.set_message_delay(1500);
    let provider = home_provider(stackspirit_dir.path(), workspace.path(), &bridge);
    provider.start(&global_input()).await.unwrap();

    let attachment = spirit_core::engine::chat::ChatAttachment {
        filename: "shot.png".to_owned(),
        mime: "image/png".to_owned(),
        url: "data:image/png;base64,iVBORw0KGgo=".to_owned(),
    };
    provider
        .send_turn(&ChatSessionId::Global, "look", None, &[attachment])
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline
        && !server
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path.ends_with("/message"))
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let requests = server.requests();
    let sent = requests
        .iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/message"))
        .unwrap_or_else(|| {
            panic!(
                "the turn is posted: {:?}",
                requests
                    .iter()
                    .map(|r| (r.method.clone(), r.path.clone()))
                    .collect::<Vec<_>>()
            )
        });
    assert!(sent.body.contains("image/png") && sent.body.contains("shot.png"));
    assert_eq!(
        sent.headers
            .get("x-stackspirit-bridge-token")
            .map(String::as_str),
        Some(BRIDGE_TOKEN)
    );

    provider.stop(&ChatSessionId::Global).await.unwrap();
    let aborted = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path == format!("/session/{NATIVE}/abort"))
        .expect("Stop aborts the Home turn");
    assert_eq!(
        aborted
            .headers
            .get("x-stackspirit-bridge-token")
            .map(String::as_str),
        Some(BRIDGE_TOKEN)
    );
}
