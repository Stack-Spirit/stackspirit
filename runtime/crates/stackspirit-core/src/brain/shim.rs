//! The warm-session shim: a loopback OpenAI-compatible endpoint (`/v1/chat/completions`,
//! `/v1/models`) that answers Hindsight's LLM calls through a dedicated **tool-less** session
//! on the already-running `opencode serve` daemon, so there is no per-call CLI spawn.
//!
//! The completion backend is the [`Completer`] trait; [`OpencodeCompleter`] talks to the daemon
//! over loopback HTTP and tests use a fake. The shim binds `127.0.0.1` only and requires its
//! random bearer token.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};

use super::model::ModelRef;
use crate::error::CoreError;

const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(120);

/// One chat message of a completion request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// `system`, `user` or `assistant`.
    pub role: String,
    /// Text content.
    pub content: String,
}

/// Produces completions for the shim.
pub trait Completer: Send + Sync {
    /// Answers `messages` with the model's text.
    fn complete(&self, messages: &[ChatMessage]) -> Result<String, CoreError>;
}

/// Where the `opencode serve` daemon listens.
#[derive(Debug, Clone)]
pub struct OpencodeDaemon {
    /// Loopback host.
    pub host: String,
    /// Port.
    pub port: u16,
    /// Basic-auth password of the daemon, when it has one.
    pub password: Option<String>,
}

/// Completes through one dedicated, tool-less session of a warm `opencode serve` daemon.
pub struct OpencodeCompleter {
    daemon: OpencodeDaemon,
    model: ModelRef,
    session: Mutex<Option<String>>,
}

impl OpencodeCompleter {
    /// Builds a completer for `model` on `daemon`; the session is created on first use.
    pub fn new(daemon: OpencodeDaemon, model: ModelRef) -> Self {
        Self {
            daemon,
            model,
            session: Mutex::new(None),
        }
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value), CoreError> {
        let io = |source| CoreError::Io {
            path: format!("{}:{}", self.daemon.host, self.daemon.port),
            source,
        };
        if self.daemon.host != "127.0.0.1" && self.daemon.host != "localhost" {
            return Err(CoreError::Invalid("the opencode daemon must be on loopback".to_owned()));
        }
        let mut stream = TcpStream::connect((self.daemon.host.as_str(), self.daemon.port)).map_err(io)?;
        stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(io)?;
        let payload = body.map(|b| b.to_string()).unwrap_or_default();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.daemon.host, self.daemon.port
        );
        if let Some(password) = &self.daemon.password {
            head.push_str(&format!(
                "Authorization: Basic {}\r\n",
                base64(format!("opencode:{password}").as_bytes())
            ));
        }
        if body.is_some() {
            head.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        head.push_str("\r\n");
        stream.write_all(head.as_bytes()).map_err(io)?;
        stream.write_all(payload.as_bytes()).map_err(io)?;
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).map_err(io)?;
        let text = String::from_utf8_lossy(&bytes);
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| CoreError::Invalid("opencode sent no HTTP status".to_owned()))?;
        Ok((status, serde_json::from_str(body).unwrap_or(Value::Null)))
    }

    fn session_id(&self) -> Result<String, CoreError> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| CoreError::Invalid("shim lock poisoned".to_owned()))?;
        if let Some(id) = guard.as_ref() {
            return Ok(id.clone());
        }
        let (status, value) = self.request("POST", "/session", Some(&json!({"title": "stackspirit-brain"})))?;
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|_| (200..300).contains(&status))
            .ok_or_else(|| CoreError::Command(format!("opencode refused POST /session (HTTP {status})")))?
            .to_owned();
        *guard = Some(id.clone());
        Ok(id)
    }
}

impl Completer for OpencodeCompleter {
    fn complete(&self, messages: &[ChatMessage]) -> Result<String, CoreError> {
        let session = self.session_id()?;
        if !session
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            return Err(CoreError::Invalid("opencode returned an unsafe session id".to_owned()));
        }
        let prompt = messages
            .iter()
            .map(|m| format!("[{}]\n{}", m.role, m.content))
            .collect::<Vec<_>>()
            .join("\n\n");
        let body = json!({
            "model": {"providerID": self.model.provider, "modelID": self.model.model},
            // Tool-less: nothing the model says can touch the machine.
            "tools": {"*": false},
            "parts": [{"type": "text", "text": prompt}],
        });
        let (status, value) = self.request("POST", &format!("/session/{session}/message"), Some(&body))?;
        if !(200..300).contains(&status) {
            if let Ok(mut guard) = self.session.lock() {
                *guard = None;
            }
            return Err(CoreError::Command(format!("opencode message failed (HTTP {status})")));
        }
        let text: String = value
            .get("parts")
            .and_then(Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default();
        if text.trim().is_empty() {
            return Err(CoreError::Command("opencode returned no text".to_owned()));
        }
        Ok(text)
    }
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A fresh random bearer token for the shim.
pub fn new_token() -> String {
    format!("{}{}", ulid::Ulid::generate(), ulid::Ulid::generate()).to_ascii_lowercase()
}

/// A running shim.
pub struct ShimServer {
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ShimServer {
    /// Binds `127.0.0.1:port` (0 picks a free port) and serves `completer` on a thread.
    pub fn start(port: u16, token: String, model_id: String, completer: Arc<dyn Completer>) -> Result<Self, CoreError> {
        let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|source| CoreError::Io {
            path: format!("127.0.0.1:{port}"),
            source,
        })?;
        let port = listener
            .local_addr()
            .map_err(|source| CoreError::Io {
                path: "shim".to_owned(),
                source,
            })?
            .port();
        listener.set_nonblocking(true).map_err(|source| CoreError::Io {
            path: "shim".to_owned(),
            source,
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let bearer = token.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let completer = Arc::clone(&completer);
                        let bearer = bearer.clone();
                        let model_id = model_id.clone();
                        std::thread::spawn(move || {
                            let _ = handle(stream, &bearer, &model_id, completer.as_ref());
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port,
            token,
            stop,
            thread: Some(thread),
        })
    }

    /// The loopback port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The OpenAI-style base URL Hindsight uses.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    /// The bearer token.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Stops the accept loop and joins it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Blocks until the accept loop ends (foreground `brain shim`).
    pub fn wait(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn respond(stream: &mut TcpStream, status: &str, body: &Value) -> std::io::Result<()> {
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn handle(mut stream: TcpStream, bearer: &str, model_id: &str, completer: &dyn Completer) -> std::io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let (head_end, content_length) = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST_BYTES {
            return respond(&mut stream, "413 Payload Too Large", &json!({"error": "too large"}));
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (pos + 4, len);
        }
    };
    while buf.len() < head_end + content_length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_REQUEST_BYTES {
            return respond(&mut stream, "413 Payload Too Large", &json!({"error": "too large"}));
        }
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let authorized = lines.any(|line| {
        line.to_ascii_lowercase().starts_with("authorization:")
            && line
                .split_once(':')
                .is_some_and(|(_, v)| v.trim() == format!("Bearer {bearer}"))
    });
    if !authorized {
        return respond(&mut stream, "401 Unauthorized", &json!({"error": "unauthorized"}));
    }
    let body = &buf[head_end..(head_end + content_length).min(buf.len())];
    match (method, path.split('?').next().unwrap_or("")) {
        ("GET", "/v1/models") => respond(
            &mut stream,
            "200 OK",
            &json!({"object": "list", "data": [{"id": model_id, "object": "model", "owned_by": "opencode"}]}),
        ),
        ("POST", "/v1/chat/completions") => {
            let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let messages: Vec<ChatMessage> = request
                .get("messages")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| ChatMessage {
                            role: item.get("role").and_then(Value::as_str).unwrap_or("user").to_owned(),
                            content: match item.get("content") {
                                Some(Value::String(text)) => text.clone(),
                                Some(Value::Array(parts)) => parts
                                    .iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                                _ => String::new(),
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            if messages.is_empty() {
                return respond(&mut stream, "400 Bad Request", &json!({"error": "messages required"}));
            }
            match completer.complete(&messages) {
                Ok(text) => respond(
                    &mut stream,
                    "200 OK",
                    &json!({
                        "id": "chatcmpl-stackspirit",
                        "object": "chat.completion",
                        "model": model_id,
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
                    }),
                ),
                Err(error) => respond(&mut stream, "502 Bad Gateway", &json!({"error": error.to_string()})),
            }
        }
        _ => respond(&mut stream, "404 Not Found", &json!({"error": "not found"})),
    }
}
