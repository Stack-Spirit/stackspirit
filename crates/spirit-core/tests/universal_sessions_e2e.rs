//! End-to-end verification tests for Universal Sessions in `spirit-core`:
//! - Single-connection Home chat streaming, mid-turn stop, image upload, and reconnect catch-up.
//! - Harness capability matrix and Brain model picker sync contracts.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use spirit_core::engine::chat::{
    ChatAttachment, ChatEndpointResolver, ChatEngine, ChatLogQuery, ChatModelTier, ChatModelView,
    ChatSessionId, ChatSessionLocation, ChatSessionState, ChatStartInput, HomeBridgeAttach,
    HomeBridgeEndpoint, HomeBridgeError, LocalChatProvider, StackspiritEndpointResolver,
    StreamSupport,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};
use spirit_core::harnesses::{
    CAPABILITY_IDS, Placement, RemoteChatMode, harness_capability, harness_capability_matrix,
};
use spirit_core::stackspirit::brain::{
    BRAIN_MODEL_LOCAL_ONLY, parse_brain_model, parse_brain_model_set, validate_brain_model,
};

const NATIVE: &str = "ses_e2e_home_1";
const HOME_SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const BRIDGE_TOKEN: &str = "bridge-token-e2e-placeholder";
const HOME_REMOTE_PORT: u16 = 1;

fn secret() -> String {
    ["not", "a", "real", "credential"].join("-")
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn default_model() -> ChatModelView {
    ChatModelView {
        id: "opencode/big-pickle".to_owned(),
        label: "Big Pickle".to_owned(),
        provider: "opencode".to_owned(),
        tier: ChatModelTier::Included,
        context_tokens: Some(128_000),
        variants: None,
    }
}

struct PanicEngine;

#[async_trait]
impl ChatEngine for PanicEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("a Home orchestrator session must never start or reuse the bundled engine");
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        panic!("a Home orchestrator session must not copy the setup model");
    }

    fn available_models(&self) -> Vec<ChatModelView> {
        vec![default_model()]
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct FakeHomeServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    created_sessions: Arc<Mutex<usize>>,
    message_delay_ms: Arc<Mutex<u64>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeHomeServer {
    fn new(expected_auth: Option<String>, sse_frames: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let created_sessions = Arc::new(Mutex::new(0));
        let message_delay_ms = Arc::new(Mutex::new(0));

        let stop_bg = Arc::clone(&stop);
        let reqs_bg = Arc::clone(&requests);
        let created_bg = Arc::clone(&created_sessions);
        let delay_bg = Arc::clone(&message_delay_ms);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = Arc::clone(&reqs_bg);
                        let created = Arc::clone(&created_bg);
                        let delay = Arc::clone(&delay_bg);
                        let auth = expected_auth.clone();
                        let frames = sse_frames.clone();
                        thread::spawn(move || {
                            handle_conn(stream, auth, frames, reqs, created, delay);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            requests,
            created_sessions,
            message_delay_ms,
            handle: Some(handle),
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn set_message_delay(&self, ms: u64) {
        *self.message_delay_ms.lock().unwrap() = ms;
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn created_sessions(&self) -> usize {
        *self.created_sessions.lock().unwrap()
    }
}

impl Drop for FakeHomeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.split('?').next()?.to_owned();
    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }
    while buf.len() < header_end + content_length {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body =
        String::from_utf8_lossy(&buf[header_end..buf.len().min(header_end + content_length)])
            .to_string();
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_json_response(stream: &mut TcpStream, status: &str, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&bytes);
}

fn handle_conn(
    mut stream: TcpStream,
    expected_auth: Option<String>,
    sse_frames: Vec<String>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    created_sessions: Arc<Mutex<usize>>,
    delay_ms: Arc<Mutex<u64>>,
) {
    let Some(req) = read_http_request(&mut stream) else {
        return;
    };
    if let Some(auth) = &expected_auth
        && req.headers.get("authorization") != Some(auth)
    {
        write_json_response(&mut stream, "401 Unauthorized", &json!({"error": "auth"}));
        return;
    }
    requests.lock().unwrap().push(req.clone());

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/global/health") => {
            write_json_response(
                &mut stream,
                "200 OK",
                &json!({"healthy": true, "version": "2.0.28"}),
            );
        }
        ("GET", "/session") => {
            write_json_response(&mut stream, "200 OK", &json!([{"id": NATIVE}]));
        }
        ("POST", "/session") => {
            *created_sessions.lock().unwrap() += 1;
            write_json_response(&mut stream, "200 OK", &json!({"id": "ses_unexpected_new"}));
        }
        ("GET", path) if path == format!("/session/{NATIVE}") => {
            write_json_response(&mut stream, "200 OK", &json!({"id": NATIVE}));
        }
        ("GET", path) if path == format!("/session/{NATIVE}/message") => {
            write_json_response(
                &mut stream,
                "200 OK",
                &json!([
                    {
                        "info": {"id": "msg_1", "role": "assistant", "time": {"created": 1}},
                        "parts": [{"type": "text", "text": "Home catch-up turn"}]
                    }
                ]),
            );
        }
        ("POST", path) if path == format!("/session/{NATIVE}/message") => {
            let ms = *delay_ms.lock().unwrap();
            if ms > 0 {
                thread::sleep(Duration::from_millis(ms));
            }
            write_json_response(&mut stream, "200 OK", &json!({"ok": true}));
        }
        ("POST", path) if path == format!("/session/{NATIVE}/abort") => {
            write_json_response(&mut stream, "200 OK", &json!(true));
        }
        ("GET", "/event") => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            for frame in sse_frames {
                let _ = stream.write_all(frame.as_bytes());
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(15));
            }
        }
        _ => {
            write_json_response(&mut stream, "404 Not Found", &json!({"error": "not found"}));
        }
    }
}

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

fn write_fake_stackspirit(dir: &Path, doc: &Value) -> PathBuf {
    let bin = dir.join("stackspirit");
    let doc_json = serde_json::to_string(doc).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"agent\" ]; then\n  exit 3\nfi\ncase \"$*\" in\n  *\"orchestrator\"*\"endpoint\"*)\n    cat <<'EOF'\n{doc_json}\nEOF\n    exit 0\n    ;;\n  *\"session\"*\"tail\"*)\n    printf '%s\\n' '{{\"events\":[{{\"seq\":1,\"ts\":\"2026-12-07T18:00:00Z\",\"role\":\"assistant\",\"text\":\"Home catch-up turn\"}}]}}'\n    exit 0\n    ;;\nesac\nexit 1\n"
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn e2e_harness_capabilities_matrix_and_brain_model_sync_contract() {
    let matrix = harness_capability_matrix();
    assert_eq!(matrix.len(), CAPABILITY_IDS.len());

    let oc = harness_capability("opencode").expect("opencode capabilities");
    assert_eq!(oc.remote_chat_mode, RemoteChatMode::NativeHttpSse);
    assert!(oc.placement.contains(&Placement::Home));
    assert!(oc.supports.streaming);
    assert!(oc.supports.stop_mid_turn);
    assert!(oc.supports.image_attachments);
    assert!(oc.supports.survives_laptop_sleep);

    let cd = harness_capability("claude-desktop").expect("claude-desktop capabilities");
    assert_eq!(cd.remote_chat_mode, RemoteChatMode::McpSurfaceOnly);
    assert_eq!(cd.placement, vec![Placement::LocalSurfaceOnly]);

    assert_eq!(
        validate_brain_model("opencode/big-pickle").unwrap(),
        "opencode/big-pickle"
    );
    assert_eq!(
        validate_brain_model(BRAIN_MODEL_LOCAL_ONLY).unwrap(),
        BRAIN_MODEL_LOCAL_ONLY
    );
    let parsed =
        parse_brain_model(br#"{"mode":"hindsight","model":"opencode/big-pickle"}"#).unwrap();
    assert_eq!(parsed.mode, "hindsight");
    assert_eq!(parsed.model.as_deref(), Some("opencode/big-pickle"));

    let set_local = parse_brain_model_set(br#"{"mode":"local_only"}"#).unwrap();
    assert_eq!(set_local.mode, "local_only");
    assert!(set_local.model.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_single_connection_home_chat_streaming_stop_image_and_reconnect() {
    let credential = secret();
    let expected_auth = format!(
        "Basic {}",
        base64(format!("opencode:{credential}").as_bytes())
    );
    let sse_frames = vec![
        format!(
            "data: {}\n\n",
            json!({
                "type": "message.updated",
                "properties": {
                    "info": {
                        "id": "msg_stream_1",
                        "role": "assistant",
                        "sessionID": NATIVE,
                        "time": {"created": 1_794_168_421_621_i64}
                    }
                }
            })
        ),
        format!(
            "data: {}\n\n",
            json!({
                "type": "message.part.updated",
                "properties": {
                    "part": {
                        "id": "prt_1",
                        "sessionID": NATIVE,
                        "messageID": "msg_stream_1",
                        "type": "text",
                        "text": "Streaming from Home"
                    }
                }
            })
        ),
        format!(
            "data: {}\n\n",
            json!({
                "type": "session.idle",
                "properties": { "sessionID": NATIVE }
            })
        ),
    ];

    let server = FakeHomeServer::new(Some(expected_auth.clone()), sse_frames);
    let bridge = FakeBridge::new(server.port());
    let workspace = tempfile::tempdir().unwrap();
    let bin_dir = tempfile::tempdir().unwrap();

    let doc = json!({
        "name": "global",
        "app": "opencode",
        "state": "running",
        "url": format!("http://127.0.0.1:{HOME_REMOTE_PORT}"),
        "native_session_id": NATIVE,
        "session_id": HOME_SESSION,
        "location": "home",
        "node": null,
        "access": "owner",
        "auth": {
            "header": "Authorization",
            "scheme": "Basic",
            "username": "opencode",
            "password": credential
        }
    });
    write_fake_stackspirit(bin_dir.path(), &doc);
    let resolver = StackspiritEndpointResolver::with_path_env(path_with(bin_dir.path()));
    let provider = LocalChatProvider::new(Arc::new(PanicEngine), workspace.path().to_path_buf())
        .with_endpoint_resolver(Arc::new(resolver) as Arc<dyn ChatEndpointResolver>)
        .with_stream_support(StreamSupport::Pinned)
        .with_home_bridge(Arc::clone(&bridge) as Arc<dyn HomeBridgeAttach>);

    // 1. Attach via single-connection bridge, send a turn, and observe streaming delta over SSE.
    let mut rx = provider.subscribe();
    let view = provider
        .start(&ChatStartInput {
            session: ChatSessionId::Global,
            project: None,
            location: ChatSessionLocation::Local,
            resume: None,
        })
        .await
        .unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    assert_eq!(server.created_sessions(), 0);

    provider
        .send(&ChatSessionId::Global, "hello")
        .await
        .unwrap();
    let mut saw_delta = false;
    let mut saw_done = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < deadline && !(saw_delta && saw_done) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            let wire = serde_json::to_string(&ev).unwrap_or_default();
            if wire.contains("Streaming from Home") {
                saw_delta = true;
            }
            if saw_delta && wire.contains("\"ready\"") {
                saw_done = true;
            }
        }
    }
    assert!(
        saw_delta && saw_done,
        "expected streaming delta and completion over HomeTransport SSE"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2. Send image attachment + mid-turn stop through the bridge.
    server.set_message_delay(1200);
    let attachment = ChatAttachment {
        filename: "e2e.png".to_owned(),
        mime: "image/png".to_owned(),
        url: "data:image/png;base64,iVBORw0KGgo=".to_owned(),
    };
    provider
        .send_turn(&ChatSessionId::Global, "inspect image", None, &[attachment])
        .await
        .unwrap();

    let wait_post = std::time::Instant::now() + Duration::from_secs(4);
    while std::time::Instant::now() < wait_post
        && !server.requests().iter().any(|r| {
            r.method == "POST" && r.path.ends_with("/message") && r.body.contains("e2e.png")
        })
    {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let msg_req = server
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.path.ends_with("/message") && r.body.contains("e2e.png"))
        .expect("image message POSTed");
    assert!(msg_req.body.contains("e2e.png") && msg_req.body.contains("image/png"));
    assert_eq!(
        msg_req
            .headers
            .get("x-stackspirit-bridge-token")
            .map(String::as_str),
        Some(BRIDGE_TOKEN)
    );

    provider.stop(&ChatSessionId::Global).await.unwrap();
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.method == "POST" && r.path == format!("/session/{NATIVE}/abort")),
        "mid-turn stop aborts on Home"
    );

    // 3. Disconnect -> typed gate (no local fallback) -> reconnect catch-up.
    bridge.set_fail(Some(HomeBridgeError::Unreachable));
    let gate_err = provider.attach(&ChatSessionId::Global).await.unwrap_err();
    assert_eq!(gate_err.code, SpiritErrorCode::Gate);
    assert!(gate_err.message.contains("chat_home_unreachable"));

    bridge.set_fail(None);
    // The fake server closes `/event` streams after its initial frames, so the SSE
    // pump may transiently report `Connecting`; poll until the session settles.
    let mut reattached = provider.attach(&ChatSessionId::Global).await.unwrap();
    let settle = std::time::Instant::now() + Duration::from_secs(5);
    while reattached.state != ChatSessionState::Ready && std::time::Instant::now() < settle {
        tokio::time::sleep(Duration::from_millis(40)).await;
        reattached = provider.attach(&ChatSessionId::Global).await.unwrap();
    }
    assert_eq!(reattached.state, ChatSessionState::Ready);
    assert_eq!(server.created_sessions(), 0);
    assert!(bridge.attach_count() >= 3);

    let log = provider
        .log(&ChatSessionId::Global, &ChatLogQuery::default())
        .await
        .unwrap();
    assert!(
        log.messages
            .iter()
            .any(|m| m.text.iter().any(|t| t.contains("Home catch-up turn"))),
        "expected Home log catch-up after reconnect"
    );
}
