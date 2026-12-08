//! The stdio MCP servers: newline-delimited JSON-RPC 2.0, plain threads, no async runtime.
//!
//! Spec: `docs/design/v0.2/home-and-surfaces.md` §7.7 and
//! `docs/design/v0.4/local-orchestrator.md` §5.4. The home server is started by an app
//! (opencode, Claude Code or any MCP-capable client) with the session and surface it
//! represents; read tools work in follow mode and every write re-reads the lease token.
//! [`proxy`] is the Mac-side variant: it answers the local methods and forwards
//! `tools/call` over the agent socket to the home.

mod backend;
mod dashboard;
mod jsonrpc;
pub(crate) mod prompts;
pub(crate) mod proxy;
mod tools;
mod workspace;

#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde_json::{Value, json};
use stackspirit_protocol::{SessionId, SurfaceId};

use crate::node_ctx::NodeRole;
use crate::{CliError, Ctx, Global, IoStreams};

use backend::Backend;

/// Options for the home `stackspirit mcp` server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOptions {
    /// Session the server writes to.
    pub session: SessionId,
    /// Surface id this server represents.
    pub surface: SurfaceId,
    /// File that holds the lease token.
    pub token_file: PathBuf,
}

/// Serves MCP JSON-RPC until stdin closes, discovering the node like every other command.
pub fn serve(io: &mut dyn IoStreams, opts: &McpOptions) -> Result<i32, CliError> {
    let global = Global::default();
    let ctx = Ctx::build(&global, io)?;
    serve_with_ctx(&ctx, io, opts)
}

/// Serves MCP JSON-RPC with an already built context.
pub(crate) fn serve_with_ctx(ctx: &Ctx, io: &mut dyn IoStreams, opts: &McpOptions) -> Result<i32, CliError> {
    if ctx.role() == NodeRole::Home {
        let store = ctx.fleet_store()?;
        store.require_session(&opts.session)?;
    }
    let backend = Backend::new(ctx, opts);
    let definitions = tools::definitions();
    serve_jsonrpc(io, |request| handle_request(&backend, &definitions, request))
}

/// Serves the read-only no-session MCP server until stdin closes.
///
/// Spec: `docs/design/relay-and-packaging.md` §3.7. It lists only the read tools and the
/// fleet-status resource and answers a write tool with JSON-RPC `-32601`; it never opens a
/// writable store, creates a surface or lease, or logs a request.
pub(crate) fn serve_read_only_with_ctx(ctx: &Ctx, io: &mut dyn IoStreams) -> Result<i32, CliError> {
    let placeholder = McpOptions {
        session: SessionId::parse("00000000000000000000000000")?,
        surface: SurfaceId("read-only".to_owned()),
        token_file: PathBuf::new(),
    };
    let backend = Backend::read_only(ctx, &placeholder);
    let definitions = tools::read_only_definitions();
    serve_jsonrpc(io, |request| handle_read_only(&backend, &definitions, request))
}

/// Handles one request of the read-only server; notifications return `None`.
fn handle_read_only(backend: &Backend<'_>, tools: &Value, request: &jsonrpc::Request) -> Option<Value> {
    if request.is_notification() {
        return None;
    }
    let id = request.id_value();
    if let Some(response) = resource_read(backend, request) {
        return Some(response);
    }
    let result = if let Some(mut result) = local_method_for(request, tools, true, false) {
        if request.method == "initialize" {
            result["serverInfo"]["name"] = json!("stackspirit-engine");
        }
        result
    } else if request.method == "tools/call" {
        let (name, arguments) = match tools_call(request) {
            Ok(call) => call,
            Err(response) => return Some(response),
        };
        if !tools::READ_ONLY_TOOLS.contains(&name.as_str()) {
            return Some(jsonrpc::error_response(
                id,
                jsonrpc::METHOD_NOT_FOUND,
                &format!(
                    "tool {name} is not available in the read-only server; \
                     the full server needs --session, --surface and --token-file"
                ),
            ));
        }
        tools::call(backend, &name, &arguments)
    } else {
        return Some(jsonrpc::error_response(
            id,
            jsonrpc::METHOD_NOT_FOUND,
            &format!("method not found: {}", request.method),
        ));
    };
    Some(jsonrpc::success(id, result))
}

/// Reads newline-delimited requests from stdin and writes one response per request.
///
/// Both the home server and the local proxy share this loop: framing, notifications and
/// parse errors are identical, only [`local_method`] and `tools/call` differ.
pub(crate) fn serve_jsonrpc(
    io: &mut dyn IoStreams,
    mut handle: impl FnMut(&jsonrpc::Request) -> Option<Value>,
) -> Result<i32, CliError> {
    loop {
        let mut line = String::new();
        let read = io.input().read_line(&mut line)?;
        if read == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let response = match jsonrpc::parse(&line) {
            Ok(request) => handle(&request),
            Err(response) => Some(response),
        };
        if let Some(response) = response {
            writeln!(
                io.out(),
                "{}",
                serde_json::to_string(&response).map_err(|error| CliError::Invalid(error.to_string()))?
            )?;
            io.out().flush()?;
        }
    }
    Ok(0)
}

/// Answers the local methods of a server that also serves the fleet-status resource.
///
/// `tools` is the caller's `tools/list` result, so the proxy can advertise only the tools
/// it may serve.
pub(crate) fn local_method_with_resources(request: &jsonrpc::Request, tools: &Value) -> Option<Value> {
    local_method_for(request, tools, true, true)
}

/// Answers the shared local methods, advertising resources only when the caller serves them.
///
/// `continuity` adds the protocol `instructions` and the `session_takeover` prompt; the
/// read-only server has no write tools, so it omits both.
fn local_method_for(request: &jsonrpc::Request, tools: &Value, resources: bool, continuity: bool) -> Option<Value> {
    let capabilities = capabilities(resources, continuity);
    match request.method.as_str() {
        "initialize" => {
            let version = request
                .params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-11-05");
            let mut result = json!({
                "protocolVersion": version,
                "capabilities": capabilities,
                "serverInfo": {"name": "stackspirit", "title": stackspirit_protocol::brand::PRODUCT_NAME, "description": stackspirit_protocol::brand::PRODUCT_DESCRIPTION, "version": env!("CARGO_PKG_VERSION")},
            });
            if let Some(hint) = client_identity_hint(&request.params) {
                result["_meta"] = json!({"stackspirit/client": hint});
            }
            if continuity {
                result["instructions"] = json!(prompts::INSTRUCTIONS);
            }
            Some(result)
        }
        // Claude Code sends this probe before initialize. A valid capability is friendlier
        // than -32601 and is accepted by the MCP clients we tested.
        "server/discover" => Some(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": capabilities,
            "serverInfo": {"name": "stackspirit", "title": stackspirit_protocol::brand::PRODUCT_NAME, "description": stackspirit_protocol::brand::PRODUCT_DESCRIPTION, "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Some(json!({})),
        "tools/list" => Some(tools.clone()),
        "prompts/list" if continuity => Some(prompts::prompts_list()),
        "resources/list" if resources => Some(dashboard::resources_list()),
        _ => None,
    }
}

/// Reads `initialize.params.clientInfo.name` and names the client and form factor it implies.
///
/// A display hint only, echoed back under `_meta["stackspirit/client"]` so the client (and a
/// transcript) can see how StackSpirit reads it. It is never stored, never compared with a
/// token and never widens what the surface may do: identity still comes from the paired
/// surface id and its token.
pub(crate) fn client_identity_hint(params: &Value) -> Option<Value> {
    let name = params.get("clientInfo")?.get("name")?.as_str()?;
    let (kind, form_factor) = stackspirit_protocol::SurfaceKind::from_client_name(name)?;
    Some(json!({
        "client": kind.store_name(),
        "form_factor": form_factor.map(stackspirit_protocol::SurfaceFormFactor::store_name),
        "label": kind.qualified_display_name(form_factor),
    }))
}

/// Returns the advertised server capabilities.
fn capabilities(resources: bool, prompts: bool) -> Value {
    let mut capabilities = json!({"tools": {"listChanged": false}});
    if resources {
        capabilities["resources"] = json!({"listChanged": false, "subscribe": false});
    }
    if prompts {
        capabilities["prompts"] = json!({"listChanged": false});
    }
    capabilities
}

/// Answers `resources/read` for the fleet-status widget; `None` for any other method.
fn resource_read(backend: &Backend<'_>, request: &jsonrpc::Request) -> Option<Value> {
    if request.method != "resources/read" {
        return None;
    }
    let id = request.id_value();
    let Some(uri) = request.params.get("uri").and_then(Value::as_str) else {
        return Some(jsonrpc::error_response(
            id,
            jsonrpc::INVALID_PARAMS,
            "resources/read requires a uri",
        ));
    };
    if uri != dashboard::RESOURCE_URI {
        return Some(jsonrpc::error_response(
            id,
            jsonrpc::RESOURCE_NOT_FOUND,
            &format!("resource not found: {uri}"),
        ));
    }
    match backend.dashboard_html() {
        Ok(html) => Some(jsonrpc::success(id, dashboard::resource_contents(&html))),
        Err(error) => Some(jsonrpc::error_response(
            id,
            jsonrpc::INTERNAL_ERROR,
            &format!("resource read failed: {error}"),
        )),
    }
}

/// Reads one `tools/call` request, or returns the ready invalid-params response.
pub(crate) fn tools_call(request: &jsonrpc::Request) -> Result<(String, Value), Value> {
    let Some(name) = request.params.get("name").and_then(Value::as_str) else {
        return Err(jsonrpc::error_response(
            request.id_value(),
            jsonrpc::INVALID_PARAMS,
            "tools/call requires a tool name",
        ));
    };
    let arguments = request.params.get("arguments").cloned().unwrap_or_else(|| json!({}));
    Ok((name.to_owned(), arguments))
}

/// Handles one parsed request; notifications return `None`.
fn handle_request(backend: &Backend<'_>, tools: &Value, request: &jsonrpc::Request) -> Option<Value> {
    if request.is_notification() {
        return None;
    }
    let id = request.id_value();
    if let Some(response) = resource_read(backend, request) {
        return Some(response);
    }
    if request.method == "prompts/get" {
        let (session, surface) = backend.binding();
        return Some(prompts::prompts_get(request, Some(&session), Some(&surface)));
    }
    let result = if let Some(result) = local_method_with_resources(request, tools) {
        result
    } else if request.method == "tools/call" {
        let (name, arguments) = match tools_call(request) {
            Ok(call) => call,
            Err(response) => return Some(response),
        };
        tools::call(backend, &name, &arguments)
    } else {
        return Some(jsonrpc::error_response(
            id,
            jsonrpc::METHOD_NOT_FOUND,
            &format!("method not found: {}", request.method),
        ));
    };
    Some(jsonrpc::success(id, result))
}
