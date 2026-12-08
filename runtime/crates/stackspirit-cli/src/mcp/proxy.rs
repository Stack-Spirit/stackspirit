//! The Mac-side MCP proxy: stdio JSON-RPC forwarded over the local agent socket.
//!
//! Spec: `docs/design/v0.4/local-orchestrator.md` §5.4 and §10.5. `initialize`,
//! `tools/list`, `ping`, `resources/list` and `resources/read` (the data-free widget shell)
//! are answered locally; `fleet_dashboard` and `fleet_ui_state` are composed from four
//! forwarded read calls. A `tools/call` is sent as a typed
//! `ToolCall` to the socket served by `stackspirit agent run`, which forwards it to the home;
//! the home checks the surface token scope and the live lease and executes the same core
//! path as its own MCP server. The proxy never opens a store, reads a secret or prints an
//! argument value, a token or an absolute local path.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use stackspirit_agent::{AgentConfig, AgentStatus, SocketRequest, SocketResponse};
use stackspirit_protocol::{SessionId, SurfaceId};

use crate::mcp::{dashboard, jsonrpc, tools};
use crate::{CliError, IoStreams};

/// How long one forwarded call may wait for the agent's reply.
///
/// The socket server itself waits up to 65 seconds for the home, then answers with a typed
/// `tool_timeout`; this leaves margin without hanging the app forever.
const REPLY_TIMEOUT: Duration = Duration::from_secs(75);

/// How long a call waits for a running, reconnecting agent to restore the home link.
const RECONNECT_GRACE: Duration = Duration::from_secs(5);

/// First and largest pause between retries inside the reconnect grace window.
const RECONNECT_BACKOFF_START: Duration = Duration::from_millis(100);
const RECONNECT_BACKOFF_MAX: Duration = Duration::from_millis(500);

/// Largest accepted socket reply line.
const MAX_REPLY_BYTES: u64 = 4 * 1024 * 1024;

/// Options for the local MCP proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyOptions {
    /// Unix socket served by `stackspirit agent run`.
    pub agent_socket: PathBuf,
    /// Paired surface this proxy represents.
    pub surface: SurfaceId,
}

/// Serves the stdio MCP proxy until stdin closes.
pub(crate) fn serve(io: &mut dyn IoStreams, opts: &ProxyOptions) -> Result<i32, CliError> {
    let definitions = local_tools();
    let mut state = ProxyState { next_request_id: 0 };
    let (stop, stopped) = mpsc::channel::<()>();
    let keepalive_opts = opts.clone();
    let keepalive = thread::spawn(move || keepalive_loop(&keepalive_opts, &stopped, KEEPALIVE_INTERVAL));
    let code = super::serve_jsonrpc(io, |request| handle_request(opts, &definitions, &mut state, request));
    drop(stop);
    let _ = keepalive.join();
    code
}

/// How often a running proxy tells the home its client is still open.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// The reserved tool name the home answers with an owner-only lease heartbeat.
const KEEPALIVE_TOOL: &str = "surface_keepalive";

/// Process-wide monotonic counter for agent-socket request ids.
static REQUEST_SEQ: AtomicU64 = AtomicU64::new(0);

/// Builds a collision-free request id across concurrent CLI and MCP proxy processes.
fn unique_request_id(prefix: &str) -> String {
    let seq = REQUEST_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    format!("{prefix}-{pid}-{nanos:x}-{seq}")
}

/// Sends the owner-only keepalive every `interval` until `stopped` disconnects.
///
/// The home refreshes the lease only when this surface already owns the session; the call
/// never acquires or takes over. Failures (agent offline, no binding) are ignored: the next
/// tick retries, and a lease that goes unrefreshed honestly turns `stale` while keeping its
/// owner.
fn keepalive_loop(opts: &ProxyOptions, stopped: &mpsc::Receiver<()>, interval: Duration) {
    loop {
        match stopped.recv_timeout(interval) {
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = forward(
                    opts,
                    &unique_request_id("keepalive"),
                    KEEPALIVE_TOOL,
                    &Value::Object(serde_json::Map::new()),
                );
            }
            _ => return,
        }
    }
}

/// Per-process counters; a request id is never the client's id, so it cannot collide with
/// an id another local client happens to send to the same agent.
struct ProxyState {
    next_request_id: u64,
}

impl ProxyState {
    fn next_request_id(&mut self) -> String {
        self.next_request_id += 1;
        unique_request_id("mcp")
    }
}

/// Returns the tool catalogue without the tools a local surface always refuses.
fn local_tools() -> Value {
    let mut definitions = tools::definitions();
    if let Some(entries) = definitions.get_mut("tools").and_then(Value::as_array_mut) {
        entries.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .is_none_or(|name| refusal(name).is_none())
        });
    }
    definitions
}

/// Returns why a tool is refused on a local surface.
fn refusal(name: &str) -> Option<&'static str> {
    match name {
        "tunnel_open" | "tunnel_close" => Some("managed SSH tunnels are opened on the control machine"),
        "secret_request" => {
            Some("home secrets are never requested from a local surface; set the value on this Mac instead")
        }
        "node_enroll" | "node_revoke" => Some("node enrollment and revocation are CLI-only on the home"),
        "surface_pair" => Some("surface pairing is CLI-only on the home"),
        "offload_policy_set" => Some("offload-policy writes are CLI-only on the home"),
        _ => None,
    }
}

/// Handles one parsed request; notifications return `None`.
fn handle_request(
    opts: &ProxyOptions,
    definitions: &Value,
    state: &mut ProxyState,
    request: &jsonrpc::Request,
) -> Option<Value> {
    if request.is_notification() {
        return None;
    }
    let id = request.id_value();
    if request.method == "prompts/get" {
        let session = bound_session(&opts.agent_socket, &opts.surface).ok();
        let session = session.as_ref().map(|session| session.to_string());
        return Some(super::prompts::prompts_get(
            request,
            session.as_deref(),
            Some(&opts.surface.to_string()),
        ));
    }
    if request.method == "resources/read" {
        return Some(resource_read(request));
    }
    if let Some(result) = super::local_method_with_resources(request, definitions) {
        return Some(jsonrpc::success(id, result));
    }
    if request.method == "tools/call" {
        let (name, arguments) = match super::tools_call(request) {
            Ok(call) => call,
            Err(response) => return Some(response),
        };
        let result = call_tool(opts, state, &name, &arguments);
        return Some(jsonrpc::success(id, result));
    }
    Some(jsonrpc::error_response(
        id,
        jsonrpc::METHOD_NOT_FOUND,
        &format!("method not found: {}", request.method),
    ))
}

/// Answers `resources/read` locally with the data-free widget shell.
///
/// The shell needs no home round-trip; the widget fills itself through `fleet_ui_state`.
fn resource_read(request: &jsonrpc::Request) -> Value {
    let id = request.id_value();
    match request.params.get("uri").and_then(Value::as_str) {
        None => jsonrpc::error_response(id, jsonrpc::INVALID_PARAMS, "resources/read requires a uri"),
        Some(uri) if uri == dashboard::RESOURCE_URI => {
            jsonrpc::success(id, dashboard::resource_contents(&dashboard::render_shell_html()))
        }
        Some(uri) => jsonrpc::error_response(id, jsonrpc::RESOURCE_NOT_FOUND, &format!("resource not found: {uri}")),
    }
}

/// Forwards one tool call or returns a typed MCP failure; it never retries.
fn call_tool(opts: &ProxyOptions, state: &mut ProxyState, name: &str, arguments: &Value) -> Value {
    if let Some(reason) = refusal(name) {
        return failure("refused", &format!("{name}: {reason}"), false);
    }
    if name == "fleet_dashboard" || name == "fleet_ui_state" {
        return match compose_ui_state(opts, state, arguments) {
            Ok(structured) if name == "fleet_ui_state" => dashboard::ui_state_result(structured),
            Ok(structured) => match dashboard::render_markdown_from_state(&structured) {
                Some(markdown) => dashboard::dashboard_result(&markdown, structured),
                None => failure(
                    "invalid_response",
                    "the home returned an unreadable fleet status",
                    false,
                ),
            },
            Err(error) => failure(&error.code, &error.message, error.retryable),
        };
    }
    let request_id = state.next_request_id();
    match forward(opts, &request_id, name, arguments) {
        Ok(result) => result,
        Err(error) => failure(&error.code, &error.message, error.retryable),
    }
}

/// Builds the structured fleet payload from four forwarded read calls.
///
/// The home serves only the existing read tools; composing them here with the shared
/// [`dashboard::ui_state`] builder keeps the payload identical to the other two modes.
fn compose_ui_state(opts: &ProxyOptions, state: &mut ProxyState, arguments: &Value) -> Result<Value, ProxyError> {
    let project = match arguments.get("project") {
        None | Some(Value::Null) => None,
        Some(Value::String(project)) => Some(project.as_str()),
        Some(_) => return Err(ProxyError::new("invalid_input", "project must be a string", false)),
    };
    let scoped = project.map_or_else(
        || serde_json::json!({}),
        |project| serde_json::json!({"project": project}),
    );
    let status: stackspirit_protocol::FleetStatus =
        serde_json::from_value(forward_json(opts, state, "fleet_status", &scoped)?)
            .map_err(|_| ProxyError::invalid_response())?;
    let capacity = forward_json(opts, state, "capacity_report", &serde_json::json!({}))
        .ok()
        .and_then(|value| serde_json::from_value::<stackspirit_protocol::CapacityReport>(value).ok());
    let queue = forward_json(opts, state, "fleet_queue", &scoped)?;
    let inbox = forward_json(opts, state, "inbox_list", &scoped)?;
    Ok(dashboard::ui_state(
        dashboard::Mode::Proxy,
        project,
        &status,
        capacity.as_ref(),
        queue,
        inbox,
    ))
}

/// Forwards one read and parses the JSON document in its text content.
fn forward_json(
    opts: &ProxyOptions,
    state: &mut ProxyState,
    tool: &str,
    arguments: &Value,
) -> Result<Value, ProxyError> {
    let request_id = state.next_request_id();
    let result = forward(opts, &request_id, tool, arguments)?;
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    if result["isError"] == true {
        let code = result["code"].as_str().unwrap_or("refused");
        return Err(ProxyError::new(code, text, result["retryable"] == true));
    }
    serde_json::from_str(text).map_err(|_| ProxyError::invalid_response())
}

/// Wraps a typed failure in the MCP content envelope, preserving its code.
///
/// The home returns the same text shape for its own tool failures; the extra `code` and
/// `retryable` members let the app distinguish a refused control tool from a lease loss.
fn failure(code: &str, message: &str, retryable: bool) -> Value {
    serde_json::json!({
        "content": [{"type": "text", "text": format!("{code}: {message}")}],
        "isError": true,
        "code": code,
        "retryable": retryable,
    })
}

/// Sends one `ToolCall` and returns the home's result or typed error unchanged.
fn forward(opts: &ProxyOptions, request_id: &str, tool: &str, arguments: &Value) -> Result<Value, ProxyError> {
    socket_ready(&opts.agent_socket)?;
    let session = bound_session(&opts.agent_socket, &opts.surface)?;
    forward_graced(
        &opts.agent_socket,
        &opts.surface,
        session,
        request_id,
        tool,
        arguments,
        RECONNECT_GRACE,
    )
}

/// Forwards one call, waiting up to `grace` while a running agent reconnects to the home.
///
/// Only an explicit `home_offline` answer from the live agent is retried: the agent refuses
/// before forwarding anything, so repeating the call can never run a write twice. Timeouts and
/// closed connections are returned as they are. When the grace window ends with the agent still
/// reconnecting, the error is `home_reconnecting`; with no agent it stays `home_offline`.
fn forward_graced(
    socket: &Path,
    surface: &SurfaceId,
    session: SessionId,
    request_id: &str,
    tool: &str,
    arguments: &Value,
    grace: Duration,
) -> Result<Value, ProxyError> {
    let deadline = Instant::now() + grace;
    let mut pause = RECONNECT_BACKOFF_START;
    loop {
        let error = match forward_session(socket, surface, session.clone(), request_id, tool, arguments) {
            Err(error) if error.agent_replied_offline => error,
            other => return other,
        };
        if !agent_is_reconnecting(socket) {
            return Err(error);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(ProxyError::new(
                "home_reconnecting",
                "the agent is running and reconnecting to the home; retry in a few seconds",
                true,
            ));
        }
        thread::sleep(pause.min(deadline - now));
        pause = (pause * 2).min(RECONNECT_BACKOFF_MAX);
    }
}

/// Reads `status.json` next to the socket: is the running agent bringing the home link up?
fn agent_is_reconnecting(socket: &Path) -> bool {
    let state_dir = match socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    matches!(AgentStatus::load(state_dir), Ok(Some(status)) if status.connection.is_recovering())
}

/// Forwards one read tool call for an explicit session over the agent socket.
///
/// Used by `session tail` on a machine with no local home. Returns `(code, message)` on failure.
pub(crate) fn forward_tool_call(
    socket: &Path,
    surface: &SurfaceId,
    session: SessionId,
    tool: &str,
    arguments: &Value,
) -> Result<Value, (String, String)> {
    let request_id = unique_request_id("cli");
    socket_ready(socket)
        .and_then(|()| forward_graced(socket, surface, session, &request_id, tool, arguments, RECONNECT_GRACE))
        .map_err(|error| (error.code, error.message))
}

/// Sends one `ToolCall` for `session` and returns the home's result or typed error unchanged.
fn forward_session(
    socket: &Path,
    surface: &SurfaceId,
    session: SessionId,
    request_id: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value, ProxyError> {
    let request = SocketRequest::ToolCall {
        request_id: request_id.to_owned(),
        surface: surface.clone(),
        session,
        tool: tool.to_owned(),
        arguments: arguments.clone(),
    };
    let mut bytes = serde_json::to_vec(&request)
        .map_err(|_| ProxyError::new("invalid_input", "the tool call could not be encoded", false))?;
    bytes.push(b'\n');

    let mut stream = UnixStream::connect(socket).map_err(|_| {
        ProxyError::home_offline("the agent socket is not accepting connections; start `stackspirit agent run`")
    })?;
    stream
        .set_write_timeout(Some(REPLY_TIMEOUT))
        .map_err(|_| ProxyError::home_offline("the agent socket could not be configured"))?;
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .map_err(|_| ProxyError::home_offline("the agent socket could not be configured"))?;
    stream
        .write_all(&bytes)
        .map_err(|_| ProxyError::home_offline("the agent socket closed before the tool call was sent"))?;

    let mut reader = BufReader::new(stream.take(MAX_REPLY_BYTES));
    let mut line = String::new();
    let read = reader.read_line(&mut line).map_err(|error| match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            ProxyError::new("tool_timeout", "the agent did not answer the tool call", true)
        }
        _ => ProxyError::home_offline("the agent closed the connection before answering the tool call"),
    })?;
    if read == 0 {
        return Err(ProxyError::home_offline(
            "the agent closed the connection before answering the tool call",
        ));
    }
    if line.len() as u64 > MAX_REPLY_BYTES {
        return Err(ProxyError::invalid_response());
    }
    let response: SocketResponse = serde_json::from_str(&line).map_err(|_| ProxyError::invalid_response())?;
    match response {
        SocketResponse::ToolResult {
            request_id: echoed,
            result,
            error,
        } => {
            if echoed != request_id {
                return Err(ProxyError::invalid_response());
            }
            match (result, error) {
                (Some(result), None) => Ok(result),
                (None, Some(error)) => Err(ProxyError {
                    agent_replied_offline: error.code == "home_offline",
                    code: error.code,
                    message: error.message,
                    retryable: error.retryable,
                }),
                _ => Err(ProxyError::invalid_response()),
            }
        }
        SocketResponse::Error { code, message } => {
            let retryable = matches!(code.as_str(), "home_offline" | "agent_timeout");
            Err(ProxyError {
                agent_replied_offline: code == "home_offline",
                code,
                message,
                retryable,
            })
        }
        SocketResponse::Ok | SocketResponse::Pong | SocketResponse::Owner { .. } => Err(ProxyError::invalid_response()),
    }
}

/// Checks that the path is a private Unix socket before connecting.
fn socket_ready(path: &Path) -> Result<(), ProxyError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            ProxyError::home_offline("the agent socket is not present; start `stackspirit agent run`")
        }
        _ => ProxyError::home_offline("the agent socket could not be inspected; start `stackspirit agent run`"),
    })?;
    if !metadata.file_type().is_socket() {
        return Err(ProxyError::new(
            "refused",
            "the agent socket path is not a Unix socket",
            false,
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(ProxyError::new(
            "refused",
            "the agent socket is accessible to other users; restart `stackspirit agent run`",
            false,
        ));
    }
    Ok(())
}

/// Reads the session bound to the paired surface next to the agent socket.
fn bound_session(socket: &Path, surface: &SurfaceId) -> Result<SessionId, ProxyError> {
    let state_dir = match socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let path = AgentConfig::surface_session_path(state_dir, surface);
    let text = fs::read_to_string(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ProxyError::new(
            "not_found",
            format!("surface {surface} has no session binding; pair it with `stackspirit agent pair`"),
            false,
        ),
        _ => ProxyError::new("io", "the surface session binding could not be read", false),
    })?;
    SessionId::parse(text.trim()).map_err(|_| {
        ProxyError::new(
            "invalid_input",
            "the surface session binding is not a valid session id",
            false,
        )
    })
}

/// One typed failure returned to the MCP client.
struct ProxyError {
    code: String,
    message: String,
    retryable: bool,
    /// The live agent answered `home_offline` before forwarding the call (safe to retry).
    agent_replied_offline: bool,
}

impl ProxyError {
    fn new(code: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            agent_replied_offline: false,
            code: code.into(),
            message: message.into(),
            retryable,
        }
    }

    fn home_offline(message: impl Into<String>) -> Self {
        Self::new("home_offline", message, true)
    }

    fn invalid_response() -> Self {
        Self::new(
            "invalid_response",
            "the agent returned an unreadable tool response",
            false,
        )
    }
}
