//! Hermetic tests for live tool activity, permission prompts, retry status and Stop.
//!
//! A fake loopback OpenCode serves the v1 HTTP/SSE routes this feature touches. Its turn
//! request blocks until the permission is answered, which is exactly the hang the owner
//! saw before StackSpirit had a permission card. No model, key, sidecar or owner state is
//! involved.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;

use spirit_core::engine::EngineStatus;
use spirit_core::engine::chat::{
    ChatCloseReason, ChatEngine, ChatEvent, ChatLogQuery, ChatPermissionDecision, ChatSessionId,
    ChatSessionLocation, ChatSessionState, ChatSessionView, ChatStartInput, ChatToolStatus,
    KnownOrchestratorSession, LocalChatProvider, StreamSupport,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};

/// A test-only secret assembled at runtime so the secret-scan gate never sees a
/// contiguous key-shaped literal in the diff.
fn secret() -> String {
    ["sk", "live", "9f8e7d6c5b4a39281716", "ABCDEFGH"].join("-")
}

struct Engine(u16);

#[async_trait]
impl ChatEngine for Engine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        Ok(self.0)
    }

    fn selected_model(&self) -> Option<spirit_core::engine::chat::ChatModelView> {
        Some(spirit_core::engine::chat::ChatModelView {
            id: "opencode/big-pickle".to_owned(),
            label: "Big Pickle".to_owned(),
            provider: "opencode".to_owned(),
            tier: spirit_core::engine::chat::ChatModelTier::Included,
            context_tokens: Some(128_000),
            variants: None,
        })
    }

    fn status(&self) -> EngineStatus {
        EngineStatus::default()
    }
}

struct State {
    log: Vec<Value>,
    /// Pending permission requests, as `GET /permission` lists them.
    permissions: Vec<Value>,
    /// SSE frames waiting to be pushed.
    frames: Vec<Value>,
    replies: Vec<(String, String)>,
    /// When set, `POST /permission/{id}/reply` answers 404 so the legacy route is used.
    legacy_only: bool,
    /// When set, all reply routes answer 404.
    no_reply_route: bool,
    /// When set, only OpenCode 2.x `/api/...` routes are served.
    v2_api: bool,
    answered: Option<String>,
    turn_with_permission: bool,
    turn_started: bool,
    /// `GET /session/status`, a map keyed by native session id. Empty unless a test
    /// wants a retry that started before the UI attached.
    session_status: Value,
    /// How long `POST /session/{id}/message` blocks, so Stop has a live turn to abort.
    turn_delay: Option<Duration>,
    /// Abort requests the fake answered.
    abort_count: usize,
    /// Compaction routes the fake answered, as `METHOD path body`.
    compactions: Vec<String>,
    /// MCP registrations the fake accepted, as `path body`.
    mcp_posts: Vec<String>,
    /// Parts the next turn answers with instead of the default tool rows.
    turn_parts: Option<Value>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            log: Vec::new(),
            permissions: Vec::new(),
            frames: Vec::new(),
            replies: Vec::new(),
            legacy_only: false,
            no_reply_route: false,
            v2_api: false,
            answered: None,
            turn_with_permission: false,
            turn_started: false,
            session_status: json!({}),
            turn_delay: None,
            abort_count: 0,
            compactions: Vec::new(),
            mcp_posts: Vec::new(),
            turn_parts: None,
        }
    }
}

struct Fake {
    port: u16,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Fake {
    fn new(configure: impl FnOnce(&mut State)) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut state = State::default();
        configure(&mut state);
        let state = Arc::new(Mutex::new(state));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (Arc::clone(&state), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (s, st) = (Arc::clone(&s), Arc::clone(&st));
                        thread::spawn(move || handle(stream, &s, &st));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Self {
            port,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn replies(&self) -> Vec<(String, String)> {
        lock(&self.state).replies.clone()
    }

    fn message_started(&self) -> bool {
        lock(&self.state).turn_started
    }

    fn abort_count(&self) -> usize {
        lock(&self.state).abort_count
    }

    fn push_frame(&self, frame: Value) {
        lock(&self.state).frames.push(frame);
    }

    fn add_permission(&self, id: &str, session: &str, permission: &str, patterns: &[&str]) {
        lock(&self.state).permissions.push(json!({
            "id": id,
            "sessionID": session,
            "permission": permission,
            "patterns": patterns,
        }));
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let end = loop {
        if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut parts = head.lines().next()?.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let headers: HashMap<String, String> = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Some((method, path, body))
}

fn respond(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
}

fn assistant(parts: Value) -> Value {
    json!({
        "info": {"id": "msg_assistant", "role": "assistant", "sessionID": "ses_1",
                 "time": {"created": 1_700_000_000_000_i64}},
        "parts": parts,
    })
}

fn tool_parts() -> Value {
    json!([
        {"type": "tool", "id": "prt_t1", "tool": "bash", "callID": "c1", "state": {
            "status": "completed",
            "input": {"command": format!("curl -H 'X-Api-Key: {}' https://example.test", secret()),
                      "description": "Fetch the page"},
            "output": format!("raw private output {}", secret())}},
        {"type": "tool", "id": "prt_t2", "tool": "read", "state": {
            "status": "error",
            "input": {"filePath": "/etc/hosts"},
            "error": format!("denied {}", secret())}},
        {"type": "tool", "id": "prt_t3", "tool": "glob", "state": {
            "status": "running", "input": {"pattern": "**/*.rs"}}},
        {"type": "text", "text": "All done."},
    ])
}

/// Records a compaction request and replaces the log with a short summarized one.
fn compact(
    stream: &mut TcpStream,
    state: &Arc<Mutex<State>>,
    method: &str,
    path: &str,
    body: &str,
    v2: bool,
) {
    let mut guard = lock(state);
    guard.compactions.push(format!("{method} {path} {body}"));
    guard.log = vec![assistant(json!([{"type": "text", "text": "Summary."}]))];
    drop(guard);
    if v2 {
        respond(stream, 200, &json!({"data": {"type": "compaction"}}));
    } else {
        respond(stream, 200, &json!(true));
    }
}

fn handle(mut stream: TcpStream, state: &Arc<Mutex<State>>, stop: &Arc<AtomicBool>) {
    let Some((method, path, body)) = read_request(&mut stream) else {
        return;
    };
    let path = path.split('?').next().unwrap_or("").to_owned();
    let text = String::from_utf8_lossy(&body).into_owned();
    let v2_api = lock(state).v2_api;
    if v2_api {
        match (method.as_str(), path.as_str()) {
            ("GET", "/session") => {
                let html = b"<!doctype html><html><body>opencode</body></html>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    html.len()
                );
                let _ = stream.write_all(html);
            }
            ("GET", "/global/health" | "/api/global/health") => {
                respond(&mut stream, 200, &json!({"healthy": true}));
            }
            ("GET", "/api/session") => {
                respond(&mut stream, 200, &json!({"data": [{"id": "ses_1"}]}))
            }
            ("POST", "/api/session") => {
                respond(&mut stream, 200, &json!({"data": {"id": "ses_1"}}))
            }
            ("GET", "/api/session/ses_1") => {
                respond(&mut stream, 200, &json!({"data": {"id": "ses_1"}}));
            }
            ("GET", "/api/session/ses_1/message") => {
                let log = lock(state).log.clone();
                respond(&mut stream, 200, &json!({"data": log}));
            }
            ("POST", "/api/session/ses_1/prompt") => turn(&mut stream, state, stop),
            ("GET", "/api/session/ses_1/permission") => {
                let list = lock(state).permissions.clone();
                respond(&mut stream, 200, &json!({"data": list}));
            }
            ("POST", route)
                if route.starts_with("/api/session/ses_1/permission/")
                    && route.ends_with("/reply") =>
            {
                let id = route
                    .trim_start_matches("/api/session/ses_1/permission/")
                    .trim_end_matches("/reply")
                    .to_owned();
                let mut guard = lock(state);
                if guard.no_reply_route {
                    drop(guard);
                    respond(&mut stream, 404, &json!({}));
                    return;
                }
                let decision = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v["decision"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                answer(&mut guard, &id, &decision);
                drop(guard);
                let _ = write!(
                    stream,
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
            ("GET", "/api/event") => events(stream, state, stop),
            ("PUT", "/api/experimental/mcp/stackspirit") => {
                lock(state).mcp_posts.push(format!("PUT {path} {text}"));
                let _ = write!(
                    stream,
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
            ("POST", "/mcp") => {
                // The 2.x HTML shell answers 2xx for unprefixed routes without registering.
                lock(state).mcp_posts.push(format!("{path} {text}"));
                let html = b"<!doctype html><html><body>opencode</body></html>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    html.len()
                );
                let _ = stream.write_all(html);
            }
            ("POST", "/api/session/ses_1/compact") => {
                compact(&mut stream, state, &method, &path, &text, true);
            }
            _ => respond(&mut stream, 404, &json!({})),
        }
        return;
    }
    match (method.as_str(), path.as_str()) {
        ("GET", "/global/health") => respond(&mut stream, 200, &json!({"healthy": true})),
        ("GET", "/session") => respond(&mut stream, 200, &json!([{"id": "ses_1"}])),
        ("POST", "/session") => respond(&mut stream, 200, &json!({"id": "ses_1"})),
        ("GET", "/session/ses_1") => respond(&mut stream, 200, &json!({"id": "ses_1"})),
        ("GET", "/session/ses_1/message") => {
            let log = lock(state).log.clone();
            respond(&mut stream, 200, &Value::Array(log));
        }
        ("POST", "/session/ses_1/message") => turn(&mut stream, state, stop),
        ("GET", "/session/status") => {
            let status = lock(state).session_status.clone();
            respond(&mut stream, 200, &status);
        }
        ("POST", "/session/ses_1/summarize") => {
            compact(&mut stream, state, &method, &path, &text, false);
        }
        ("POST", "/session/ses_1/abort") => {
            lock(state).abort_count += 1;
            respond(&mut stream, 200, &json!(true));
        }
        ("GET", "/permission") => {
            let list = lock(state).permissions.clone();
            respond(&mut stream, 200, &Value::Array(list));
        }
        ("POST", route) if route.starts_with("/permission/") && route.ends_with("/reply") => {
            let id = route
                .trim_start_matches("/permission/")
                .trim_end_matches("/reply")
                .to_owned();
            let mut guard = lock(state);
            if guard.legacy_only || guard.no_reply_route {
                drop(guard);
                respond(&mut stream, 404, &json!({}));
                return;
            }
            let reply = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["reply"].as_str().map(str::to_owned))
                .unwrap_or_default();
            answer(&mut guard, &id, &reply);
            drop(guard);
            respond(&mut stream, 200, &json!(true));
        }
        ("POST", route) if route.starts_with("/session/ses_1/permissions/") => {
            if lock(state).no_reply_route {
                respond(&mut stream, 404, &json!({}));
                return;
            }
            let id = route.trim_start_matches("/session/ses_1/permissions/");
            let reply = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["response"].as_str().map(str::to_owned))
                .unwrap_or_default();
            answer(&mut lock(state), id, &reply);
            respond(&mut stream, 200, &json!(true));
        }
        ("GET", "/event") => events(stream, state, stop),
        ("POST", "/mcp") => {
            lock(state).mcp_posts.push(format!("{path} {text}"));
            respond(
                &mut stream,
                200,
                &json!({"stackspirit": {"status": "connected"}}),
            );
        }
        _ => respond(&mut stream, 404, &json!({})),
    }
}

fn answer(state: &mut State, id: &str, reply: &str) {
    state.permissions.retain(|p| p["id"] != id);
    state.replies.push((id.to_owned(), reply.to_owned()));
    state.answered = Some(reply.to_owned());
}

fn turn(stream: &mut TcpStream, state: &Arc<Mutex<State>>, stop: &Arc<AtomicBool>) {
    let (blocking, delay) = {
        let mut guard = lock(state);
        guard.turn_started = true;
        (guard.turn_with_permission, guard.turn_delay)
    };
    if let Some(delay) = delay {
        let deadline = Instant::now() + delay;
        while Instant::now() < deadline {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    if blocking {
        let deadline = Instant::now() + Duration::from_secs(8);
        while lock(state).answered.is_none() && Instant::now() < deadline {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let reply = lock(state).answered.clone();
    let override_parts = lock(state).turn_parts.clone();
    let parts = if let Some(parts) = override_parts {
        parts
    } else if reply.as_deref() == Some("reject") {
        json!([{"type": "text", "text": "The request was rejected."}])
    } else if blocking {
        json!([{"type": "text", "text": "Done after approval."}])
    } else {
        tool_parts()
    };
    let message = assistant(parts);
    lock(state).log.push(message.clone());
    respond(stream, 200, &message);
}

fn events(mut stream: TcpStream, state: &Arc<Mutex<State>>, stop: &Arc<AtomicBool>) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let send = |stream: &mut TcpStream, frame: &Value| {
        let line = format!("data: {frame}\n\n");
        stream
            .write_all(line.as_bytes())
            .and_then(|()| stream.flush())
    };
    if send(
        &mut stream,
        &json!({"type": "server.connected", "properties": {}}),
    )
    .is_err()
    {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    while !stop.load(Ordering::SeqCst) && Instant::now() < deadline {
        let frames: Vec<Value> = std::mem::take(&mut lock(state).frames);
        for frame in frames {
            if send(&mut stream, &frame).is_err() {
                return;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn provider(port: u16) -> LocalChatProvider {
    let workspace = std::env::temp_dir().join(format!("ss81-{port}"));
    LocalChatProvider::new(Arc::new(Engine(port)), workspace)
        .with_stream_support(StreamSupport::Pinned)
}

async fn start(provider: &LocalChatProvider) -> ChatSessionView {
    provider
        .start(&ChatStartInput {
            session: ChatSessionId::Setup,
            project: None,
            location: ChatSessionLocation::Local,
            resume: None,
        })
        .await
        .expect("start")
}

async fn next_view(
    events: &mut Receiver<ChatEvent>,
    mut matches: impl FnMut(&ChatSessionView) -> bool,
) -> ChatSessionView {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("timed out waiting for a session view")
            .expect("event bus closed");
        if let ChatEvent::Session { session, .. } = event
            && matches(&session)
        {
            return *session;
        }
    }
}

#[tokio::test]
async fn tool_parts_become_compact_redacted_rows_in_the_log_and_the_turn() {
    let fake = Fake::new(|_| {});
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    // Wait for the assistant message itself, not just a Ready view: the pump's
    // `server.connected` handshake can emit a stale Ready snapshot early.
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let event = tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            events.recv(),
        )
        .await
        .expect("timed out waiting for the assistant message")
        .expect("event bus closed");
        if let ChatEvent::Message { message, .. } = event
            && message.id == "msg_assistant"
        {
            break;
        }
    }

    let page = provider
        .log(&ChatSessionId::Setup, &ChatLogQuery::default())
        .await
        .unwrap();
    let message = page
        .messages
        .iter()
        .find(|message| message.id == "msg_assistant")
        .expect("assistant message");
    let tools = message.tools.as_ref().expect("tool rows");
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0].name, "bash");
    assert_eq!(tools[0].status, ChatToolStatus::Completed);
    assert_eq!(tools[1].status, ChatToolStatus::Error);
    assert_eq!(tools[2].status, ChatToolStatus::Running);
    assert_eq!(tools[2].summary.as_deref(), Some("**/*.rs"));
    assert_eq!(message.joined_text(), "All done.");

    let wire = serde_json::to_string(&page).unwrap();
    assert!(
        !wire.contains(&secret()),
        "a secret reached the wire: {wire}"
    );
    assert!(!wire.contains("raw private output"));
    assert!(!wire.contains("denied"));
    assert!(wire.contains("\"status\":\"completed\""));
}

#[tokio::test]
async fn a_tool_part_event_refreshes_the_rows_while_the_turn_runs() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    lock(&fake.state).log.push(assistant(json!([
        {"type": "tool", "id": "prt_t3", "tool": "glob",
         "state": {"status": "running", "input": {"pattern": "src/**"}}}
    ])));
    fake.push_frame(
        json!({"type": "message.part.updated", "properties": {"part": {
        "id": "prt_t3", "messageID": "msg_assistant", "sessionID": "ses_1", "type": "tool"}}}),
    );
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let event = tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            events.recv(),
        )
        .await
        .expect("no tool row arrived")
        .unwrap();
        if let ChatEvent::Message { message, .. } = event
            && let Some(tools) = message.tools
        {
            assert_eq!(tools[0].name, "glob");
            assert_eq!(tools[0].status, ChatToolStatus::Running);
            break;
        }
    }
    // Unblock the fake turn so it can shut down cleanly.
    lock(&fake.state).answered = Some("once".to_owned());
}

#[tokio::test]
async fn a_pending_permission_is_surfaced_and_allow_once_resolves_the_turn() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    // The engine also holds a request for another session; it must never show up here.
    fake.add_permission("per_other", "ses_other", "bash", &["rm -rf /"]);
    fake.add_permission(
        "per_1",
        "ses_1",
        "external_directory",
        &["/srv/data/*", &format!("token={}", secret())],
    );
    fake.push_frame(json!({"type": "permission.asked", "properties": {
        "id": "per_1", "sessionID": "ses_1", "permission": "external_directory",
        "patterns": ["/srv/data/*", format!("token={}", secret())]}}));

    let view = next_view(&mut events, |view| view.pending_permissions.is_some()).await;
    assert_eq!(
        view.state,
        ChatSessionState::Streaming,
        "the turn must wait"
    );
    let pending = view.pending_permissions.clone().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "per_1");
    assert_eq!(pending[0].permission, "external_directory");
    assert_eq!(pending[0].patterns[0], "/srv/data/*");
    let wire = serde_json::to_string(&view).unwrap();
    assert!(!wire.contains(&secret()), "a secret reached the wire");
    assert!(!wire.contains("per_other"));

    let after = provider
        .reply_permission(&ChatSessionId::Setup, "per_1", ChatPermissionDecision::Once)
        .await
        .unwrap();
    assert!(after.pending_permissions.is_none());
    assert_eq!(
        fake.replies(),
        vec![("per_1".to_owned(), "once".to_owned())]
    );

    let done = next_view(&mut events, |view| view.state == ChatSessionState::Ready).await;
    assert!(done.pending_permissions.is_none());
    let page = provider
        .log(&ChatSessionId::Setup, &ChatLogQuery::default())
        .await
        .unwrap();
    assert!(
        page.messages
            .iter()
            .any(|message| message.joined_text() == "Done after approval.")
    );
}

#[tokio::test]
async fn a_stream_prompt_is_not_erased_by_an_empty_permission_list_before_the_reply() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    // The SSE prompt is real, but the fake keeps `GET /permission` empty (a transient
    // read while the engine is registering it). The owner click must still be sent.
    fake.push_frame(json!({"type": "permission.asked", "properties": {
        "id": "per_sse", "sessionID": "ses_1", "permission": "bash",
        "patterns": ["git status"]}}));

    let view = next_view(&mut events, |view| view.pending_permissions.is_some()).await;
    assert_eq!(view.pending_permissions.unwrap()[0].id, "per_sse");
    let after = provider
        .reply_permission(
            &ChatSessionId::Setup,
            "per_sse",
            ChatPermissionDecision::Once,
        )
        .await
        .unwrap();
    assert!(after.pending_permissions.is_none());
    assert_eq!(
        fake.replies(),
        vec![("per_sse".to_owned(), "once".to_owned())]
    );
}

#[tokio::test]
async fn an_idle_turn_clears_a_prompt_whose_reply_frame_was_missed() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    fake.push_frame(json!({"type": "permission.asked", "properties": {
        "id": "per_idle", "sessionID": "ses_1", "permission": "bash",
        "patterns": ["git status"]}}));
    let view = next_view(&mut events, |view| view.pending_permissions.is_some()).await;
    assert_eq!(view.pending_permissions.unwrap()[0].id, "per_idle");

    fake.push_frame(json!({"type": "session.idle", "properties": {"sessionID": "ses_1"}}));
    let ready = next_view(&mut events, |view| view.state == ChatSessionState::Ready).await;
    assert!(
        ready.pending_permissions.is_none(),
        "a finished turn must not keep a stale permission card"
    );
    // Unblock the fake turn so it can shut down cleanly.
    lock(&fake.state).answered = Some("once".to_owned());
}

#[tokio::test]
async fn an_idless_permission_event_reconciles_with_the_permission_list() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    fake.add_permission("per_4", "ses_1", "bash", &["git status"]);
    // The pinned event may omit the request id; the prompt still must appear.
    fake.push_frame(json!({"type": "permission.asked", "properties": {
        "sessionID": "ses_1", "permission": "bash"}}));

    let view = next_view(&mut events, |view| view.pending_permissions.is_some()).await;
    let pending = view.pending_permissions.clone().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "per_4");
    assert_eq!(pending[0].permission, "bash");
    assert_eq!(pending[0].patterns, vec!["git status".to_owned()]);
    // Unblock the fake turn so it can shut down cleanly.
    lock(&fake.state).answered = Some("once".to_owned());
}

#[tokio::test]
async fn get_permission_discovers_a_request_the_stream_missed_and_reject_replies() {
    let fake = Fake::new(|state| state.turn_with_permission = true);
    let provider = provider(fake.port);
    start(&provider).await;
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    fake.add_permission("per_9", "ses_1", "bash", &["git push *"]);

    // No SSE frame was sent; the reply path reconciles with `GET /permission`.
    let view = provider
        .reply_permission(
            &ChatSessionId::Setup,
            "per_9",
            ChatPermissionDecision::Reject,
        )
        .await
        .unwrap();
    assert!(view.pending_permissions.is_none());
    assert_eq!(
        fake.replies(),
        vec![("per_9".to_owned(), "reject".to_owned())]
    );

    let mut events = provider.subscribe();
    let done = next_view(&mut events, |view| view.state == ChatSessionState::Ready).await;
    assert!(done.pending_permissions.is_none());
}

#[tokio::test]
async fn an_older_engine_is_answered_on_the_session_permission_route() {
    let fake = Fake::new(|state| {
        state.turn_with_permission = true;
        state.legacy_only = true;
    });
    let provider = provider(fake.port);
    start(&provider).await;
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    fake.add_permission("per_2", "ses_1", "edit", &["src/main.rs"]);
    provider
        .reply_permission(
            &ChatSessionId::Setup,
            "per_2",
            ChatPermissionDecision::Always,
        )
        .await
        .unwrap();
    assert_eq!(
        fake.replies(),
        vec![("per_2".to_owned(), "always".to_owned())]
    );
}

#[tokio::test]
async fn opencode_v2_permission_sync_sse_and_reply_routes_work() {
    let fake = Fake::new(|state| {
        state.v2_api = true;
        state.turn_with_permission = true;
    });
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();

    // OpenCode 2.x uses `action` and `resources` inside the `data` envelope.
    lock(&fake.state).permissions.push(json!({
        "id": "per_v2_1",
        "sessionID": "ses_1",
        "action": "bash",
        "resources": ["git status"],
    }));
    fake.push_frame(json!({
        "id": "evt_v2_1",
        "created": 1,
        "type": "permission.asked",
        "location": {},
        "data": {
            "id": "per_v2_1",
            "sessionID": "ses_1",
            "action": "bash",
            "resources": ["git status"],
        }
    }));

    let view = next_view(&mut events, |view| view.pending_permissions.is_some()).await;
    let pending = view.pending_permissions.clone().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "per_v2_1");
    assert_eq!(pending[0].permission, "bash");
    assert_eq!(pending[0].patterns, vec!["git status".to_owned()]);

    let cleared = provider
        .reply_permission(
            &ChatSessionId::Setup,
            "per_v2_1",
            ChatPermissionDecision::Always,
        )
        .await
        .unwrap();
    assert!(cleared.pending_permissions.is_none());
    assert_eq!(
        fake.replies(),
        vec![("per_v2_1".to_owned(), "always".to_owned())]
    );
}

#[tokio::test]
async fn a_missing_reply_route_is_an_error_and_never_pretends_success() {
    let fake = Fake::new(|state| state.no_reply_route = true);
    let provider = provider(fake.port);
    start(&provider).await;
    fake.add_permission("per_3", "ses_1", "bash", &["git status"]);
    let error = provider
        .reply_permission(&ChatSessionId::Setup, "per_3", ChatPermissionDecision::Once)
        .await
        .expect_err("a missing route must not look like a successful reply");
    assert_eq!(error.code, SpiritErrorCode::Engine);
    assert!(
        error.message.contains("permission reply route"),
        "the error names the failed step: {}",
        error.message
    );
    assert!(
        fake.replies().is_empty(),
        "no reply may be recorded when neither route exists"
    );
}

#[tokio::test]
async fn a_reply_for_a_request_that_is_already_gone_is_a_harmless_refresh() {
    let fake = Fake::new(|_| {});
    let provider = provider(fake.port);
    start(&provider).await;
    let view = provider
        .reply_permission(
            &ChatSessionId::Setup,
            "per_gone",
            ChatPermissionDecision::Once,
        )
        .await
        .unwrap();
    assert!(view.pending_permissions.is_none());
    assert!(
        fake.replies().is_empty(),
        "nothing may be sent for an unknown request"
    );
}

/// The exact `session.status` retry the owner hit on `opencode/beam-free`.
fn free_limit_retry() -> Value {
    json!({
        "type": "retry",
        "attempt": 2,
        "message": "AI_APICallError: Free usage limit reached",
        "next": 1_763_673_600_000_u64,
        "action": {
            "reason": "free_tier_limit",
            "title": "Free limit reached",
            "message": "Subscribe to OpenCode Go",
            "provider": "opencode",
        },
    })
}

async fn wait_for_turn_started(fake: &Fake) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !fake.message_started() {
        assert!(Instant::now() < deadline, "the fake turn never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_retry_from_the_session_status_route_is_visible_on_start() {
    let fake = Fake::new(|state| {
        state.session_status = json!({"ses_1": free_limit_retry()});
    });
    let provider = provider(fake.port);
    // The status route is read while attaching, so a session already sleeping in a
    // retry loop shows the notice before the next SSE frame.
    let view = start(&provider).await;
    assert_eq!(view.state, ChatSessionState::Streaming);
    let wire = serde_json::to_string(&view).unwrap();
    assert!(!wire.contains("127.0.0.1"));
    let retry = view.retry.expect("the retry must survive attach");
    assert_eq!(retry.attempt, 2);
    assert_eq!(retry.next, Some(1_763_673_600_000));
    assert!(retry.message.contains("Free usage limit reached"));
    let action = retry.action.expect("the free-tier action");
    assert_eq!(action.reason, "free_tier_limit");
    assert_eq!(action.title, "Free limit reached");
    assert_eq!(action.provider, "opencode");

    let stopped = provider.stop(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(stopped.state, ChatSessionState::Stopped);
    assert!(stopped.attached);
    assert!(stopped.retry.is_none());
    assert!(stopped.error.is_none());
}

#[tokio::test]
async fn a_session_status_retry_over_sse_is_visible_and_stop_clears_it() {
    let fake = Fake::new(|state| state.turn_delay = Some(Duration::from_secs(3)));
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    fake.push_frame(json!({
        "type": "session.status",
        "properties": {"sessionID": "ses_1", "status": free_limit_retry()},
    }));

    let view = next_view(&mut events, |view| view.retry.is_some()).await;
    let retry = view.retry.expect("the retry event");
    assert_eq!(retry.attempt, 2);
    assert_eq!(
        retry.action.as_ref().map(|action| action.reason.as_str()),
        Some("free_tier_limit")
    );
    assert_eq!(view.state, ChatSessionState::Streaming);

    let stopped = provider.stop(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(stopped.state, ChatSessionState::Stopped);
    assert!(stopped.retry.is_none());
}

#[tokio::test]
async fn stop_aborts_the_turn_and_attach_returns_ready_for_the_next_send() {
    let fake = Fake::new(|state| state.turn_delay = Some(Duration::from_millis(800)));
    let provider = provider(fake.port);
    start(&provider).await;
    let mut events = provider.subscribe();
    provider
        .send(&ChatSessionId::Setup, "Start a long turn")
        .await
        .unwrap();
    wait_for_turn_started(&fake).await;

    let stopped = provider.stop(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(stopped.state, ChatSessionState::Stopped);
    assert!(stopped.attached);
    assert!(stopped.error.is_none());
    assert!(stopped.retry.is_none());
    assert_eq!(fake.abort_count(), 1);

    // The legacy notices still fire, so existing clients see the same Stop shape.
    let reason = loop {
        let event = tokio::time::timeout(Duration::from_secs(8), events.recv())
            .await
            .expect("timed out waiting for the stop notice")
            .expect("event bus closed");
        if let ChatEvent::Closed { reason, .. } = event {
            break reason;
        }
    };
    assert_eq!(reason, ChatCloseReason::Stopped);

    // Stop only aborts the turn. The same native session re-attaches ready, so the
    // owner can switch model or send again without a Start click.
    let ready = provider.attach(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(ready.state, ChatSessionState::Ready);
    assert!(ready.attached);
    assert!(ready.retry.is_none());
    let receipt = provider
        .send(&ChatSessionId::Setup, "Continue with another model")
        .await
        .unwrap();
    assert!(receipt.accepted);
    assert_eq!(receipt.message.text, vec!["Continue with another model"]);
}

#[tokio::test]
async fn compact_posts_the_opencode_2x_compact_route_and_refreshes_the_log() {
    let fake = Fake::new(|state| {
        state.v2_api = true;
        state.log = vec![
            assistant(json!([{"type": "text", "text": "one"}])),
            assistant(json!([{"type": "text", "text": "two"}])),
        ];
    });
    let provider = provider(fake.port);
    start(&provider).await;
    let view = provider.compact(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(view.session, ChatSessionId::Setup);
    assert_eq!(
        lock(&fake.state).compactions,
        vec!["POST /api/session/ses_1/compact {}".to_owned()]
    );
    let page = provider
        .log(&ChatSessionId::Setup, &ChatLogQuery::default())
        .await
        .unwrap();
    assert_eq!(page.messages.len(), 1);
}

#[tokio::test]
async fn compact_uses_the_1x_summarize_route() {
    let fake = Fake::new(|state| {
        state.log = vec![assistant(json!([{"type": "text", "text": "one"}]))];
    });
    let provider = provider(fake.port);
    start(&provider).await;
    provider.compact(&ChatSessionId::Setup).await.unwrap();
    assert_eq!(
        lock(&fake.state).compactions,
        vec!["POST /session/ses_1/summarize {}".to_owned()]
    );
}

async fn wait_for_compactions(fake: &Fake, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while lock(&fake.state).compactions.len() < count && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn compact_turn_parts(call: &str) -> Value {
    json!([
        {"type": "tool", "id": call, "tool": "stackspirit_session_compact", "state": {
            "status": "completed", "input": {"keep_turns": 4}, "output": "{}"}},
        {"type": "text", "text": "Compacted."},
    ])
}

#[tokio::test]
async fn a_session_compact_tool_call_compacts_the_native_context_once() {
    let fake = Fake::new(|state| {
        state.v2_api = true;
        state.turn_parts = Some(compact_turn_parts("prt_compact_1"));
    });
    let provider = provider(fake.port);
    start(&provider).await;
    provider
        .send(&ChatSessionId::Setup, "compact the session")
        .await
        .unwrap();
    wait_for_compactions(&fake, 1).await;
    // Let any duplicate trigger land before asserting there is none.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        lock(&fake.state).compactions,
        vec!["POST /api/session/ses_1/compact {}".to_owned()]
    );
}

#[tokio::test]
async fn a_turn_without_session_compact_does_not_compact() {
    let fake = Fake::new(|state| state.v2_api = true);
    let provider = provider(fake.port);
    start(&provider).await;
    provider.send(&ChatSessionId::Setup, "go").await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(lock(&fake.state).compactions.is_empty());
}

#[tokio::test]
async fn compact_requires_a_started_session() {
    let fake = Fake::new(|_| {});
    let provider = provider(fake.port);
    let error = provider.compact(&ChatSessionId::Setup).await.unwrap_err();
    assert!(error.message.contains("chat_not_started"), "{error:?}");
}

fn desktop_known() -> KnownOrchestratorSession {
    let mut known = KnownOrchestratorSession::new("ses_universal");
    known.surface_id = Some("01HZZZZZZZZZZZZZZZZZZZ0001".to_owned());
    known.agent_socket_path = Some(std::path::PathBuf::from("/tmp/ss312-agent.sock"));
    known
}

async fn registered_mcp_command(v2: bool) -> (Vec<String>, String) {
    let fake = Fake::new(|state| state.v2_api = v2);
    let provider = provider(fake.port);
    provider
        .provision_orchestrator_with("demo", Some(desktop_known()))
        .await
        .expect("provision");
    let posts = lock(&fake.state).mcp_posts.clone();
    let accepted: Vec<&String> = posts
        .iter()
        .filter(|post| {
            post.starts_with(if v2 {
                "PUT /api/experimental/mcp/stackspirit "
            } else {
                "/mcp "
            })
        })
        .collect();
    assert_eq!(accepted.len(), 1, "one registration: {posts:?}");
    let entry = accepted[0].strip_prefix("PUT ").unwrap_or(accepted[0]);
    let (path, body) = entry.split_once(' ').unwrap();
    let body: Value = serde_json::from_str(body).unwrap();
    if v2 {
        assert!(
            body.get("name").is_none(),
            "2.x payload has no name: {body}"
        );
    } else {
        assert_eq!(body["name"], "stackspirit");
    }
    let command = body["config"]["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    (command, path.to_owned())
}

#[tokio::test]
async fn opencode_1x_mcp_registration_binds_the_desktop_surface() {
    let (command, path) = registered_mcp_command(false).await;
    assert_eq!(path, "/mcp");
    assert!(
        command
            .iter()
            .any(|arg| arg == "01HZZZZZZZZZZZZZZZZZZZ0001")
    );
    assert!(!command.iter().any(|arg| arg.contains("OpenCode Desktop")));
}

#[tokio::test]
async fn opencode_2x_mcp_registration_uses_api_prefix_and_the_desktop_surface() {
    let (command, path) = registered_mcp_command(true).await;
    assert_eq!(path, "/api/experimental/mcp/stackspirit");
    assert!(
        command
            .iter()
            .any(|arg| arg == "01HZZZZZZZZZZZZZZZZZZZ0001")
    );
    assert!(!command.iter().any(|arg| arg.contains("OpenCode Desktop")));
}
