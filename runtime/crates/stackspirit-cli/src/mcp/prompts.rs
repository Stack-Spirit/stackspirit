//! The continuity protocol text every StackSpirit MCP server hands to its client.
//!
//! `initialize.instructions` carries the short protocol, and the `session_takeover` prompt
//! returns the exact first message for a bound session. Nothing here reads a store, a token
//! file or a secret: only the session and surface ids, which are not secrets.

use serde_json::{Value, json};

use super::jsonrpc;

/// Name of the one prompt the servers publish.
pub(crate) const TAKEOVER_PROMPT: &str = "session_takeover";

/// The concise continuity protocol returned as `initialize.instructions`.
pub(crate) const INSTRUCTIONS: &str = "\
StackSpirit continuity protocol. You are a surface of one orchestrator session; the home owns the session and its lease.
1. First, call session_resume with takeover: true. It acquires the session and returns the bounded, secret-free context in one call (session_context is only a read-only refresh). If it answers active_turn_requires_stop, ask the user, then repeat with stop_active: true; if it answers active_turn_not_stoppable, tell the user to finish or stop the turn on that surface first.
2. After every exchange, log BOTH the user's message and your reply in one session_append call using user_text and assistant_text (or turns: [{role, text}]). A single {role, text} still works. Give each call a unique idempotency_key (a fresh value per exchange, reused only when retrying the same exchange; per-entry keys are derived from it, so retries never duplicate).
3. If any tool answers that the session was \"Taken over by\" another surface, stop immediately and tell the user. Do not retry or re-take it.
4. Ask the user before any public or irreversible action (publishing, pushing, sending, deleting).
5. Never read, print or request secrets, tokens or .env files. You only ever see secret names.
6. Retain durable decisions and facts to the shared Brain with brain_retain; call brain_reflect when refreshing the mental model.
7. When the user asks to park the session on Home, finish logging the current exchange with session_append, retain open decisions with brain_retain, then call orchestrator_move with target: \"home\" (hand_off defaults to true: it writes a clean switch capsule, moves the host and releases your lease; a node_offline answer changes nothing). Use session_release only to drop this surface's lease without moving the host. Tell the user the session is ready for Home and stop writing. Do not take the session back.";

/// Returns the `prompts/list` result.
pub(crate) fn prompts_list() -> Value {
    json!({
        "prompts": [{
            "name": TAKEOVER_PROMPT,
            "title": "Take over the StackSpirit session",
            "description": "The exact first message for continuing this StackSpirit session here: resume, read context, log every turn.",
            "arguments": [{
                "name": "session",
                "description": "Session id to take over. Defaults to the session this server is bound to.",
                "required": false
            }]
        }]
    })
}

/// Builds the takeover prompt text for the bound session and surface.
pub(crate) fn takeover_text(session: Option<&str>, surface: Option<&str>) -> String {
    let session_line = match session {
        Some(session) => format!("session \"{session}\""),
        None => "the bound session".to_owned(),
    };
    let surface_line = match surface {
        Some(surface) => format!(" as surface \"{surface}\""),
        None => String::new(),
    };
    format!(
        "Continue {session_line}{surface_line} through the StackSpirit MCP tools.\n\
         1. Call session_resume with takeover: true{session_arg}.\n\
         2. Read the context session_resume returned before answering (session_context only refreshes it).\n\
         3. After every exchange, call session_append once with user_text and assistant_text and a unique idempotency_key.\n\
         4. If a tool says \"Taken over by\" another surface, stop and tell me.\n\
         5. Ask me before any public action. Never read secrets, tokens or .env files.\n\
         6. Retain durable decisions and facts with brain_retain (brain_reflect to refresh the mental model).\n\
         7. If I ask you to park the session on Home, log the exchange, retain open decisions, tell me it is ready for Home, and stop writing.",
        session_arg = session.map(|id| format!(" and session \"{id}\"")).unwrap_or_default(),
    )
}

/// Answers `prompts/get`; `bound` is the session this server is bound to, if known.
pub(crate) fn prompts_get(request: &jsonrpc::Request, bound: Option<&str>, surface: Option<&str>) -> Value {
    let id = request.id_value();
    let name = request.params.get("name").and_then(Value::as_str);
    if name != Some(TAKEOVER_PROMPT) {
        return jsonrpc::error_response(
            id,
            jsonrpc::INVALID_PARAMS,
            &format!("unknown prompt: {}", name.unwrap_or("")),
        );
    }
    let argument = request
        .params
        .get("arguments")
        .and_then(|arguments| arguments.get("session"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = argument
        && !(value.len() == 26 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    {
        return jsonrpc::error_response(id, jsonrpc::INVALID_PARAMS, "session must be a 26-character session id");
    }
    let text = takeover_text(argument.or(bound), surface);
    jsonrpc::success(
        id,
        json!({
            "description": "Take over the StackSpirit session",
            "messages": [{"role": "user", "content": {"type": "text", "text": text}}]
        }),
    )
}
