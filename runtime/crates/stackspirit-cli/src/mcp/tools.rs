//! Tool catalogue and JSON-RPC result envelopes for `stackspirit mcp`.
//!
//! Spec: `docs/design/v0.2/home-and-surfaces.md` §7.7. A tool failure is not a JSON-RPC
//! error: `tools/call` returns `{"isError":true,"content":[{"type":"text",...}]}` so the
//! model sees the refusal text, including the takeover notice.

use serde_json::{Value, json};

use crate::CliError;
use crate::output::kind_name;

use super::backend::Backend;

/// A tool-level failure with the stable error kind and the human text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    /// Stable kind name (`invalid_input`, `not_found`, `refused`, ...).
    pub kind: String,
    /// Human-readable message.
    pub message: String,
}

impl ToolError {
    /// Builds one tool error.
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
        }
    }

    /// Builds an `invalid_input` error.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }

    /// Builds a `refused` error.
    pub fn refused(message: impl Into<String>) -> Self {
        Self::new("refused", message)
    }
}

impl From<CliError> for ToolError {
    fn from(error: CliError) -> Self {
        Self::new(kind_name(error.kind()), error.to_string())
    }
}

impl From<stackspirit_core::CoreError> for ToolError {
    fn from(error: stackspirit_core::CoreError) -> Self {
        Self::new(kind_name(error.kind()), error.to_string())
    }
}

impl From<stackspirit_store::StoreError> for ToolError {
    fn from(error: stackspirit_store::StoreError) -> Self {
        Self::new(kind_name(error.kind()), error.to_string())
    }
}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        Self::new("io", format!("io: {error}"))
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(error: serde_json::Error) -> Self {
        Self::new("invalid_input", format!("json: {error}"))
    }
}

impl From<stackspirit_protocol::ProtocolError> for ToolError {
    fn from(error: stackspirit_protocol::ProtocolError) -> Self {
        Self::new(kind_name(error.kind()), error.to_string())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.kind, self.message)
    }
}

/// The read tools the no-session server lists and serves.
pub const READ_ONLY_TOOLS: [&str; 15] = [
    "fleet_status",
    "fleet_dashboard",
    "fleet_ui_state",
    "fleet_queue",
    "inbox_list",
    "capacity_report",
    "session_tail",
    "session_context",
    "brain_recall",
    "harness_capabilities",
    "workspace_list",
    "workspace_read",
    "workspace_grep",
    "workspace_git_status",
    "workspace_git_diff",
];

/// Returns the `tools/list` result of the read-only server: the read tools.
///
/// `session_tail` takes its session as a required argument because there is no session to
/// default to.
pub fn read_only_definitions() -> Value {
    let mut all = definitions();
    let tools: Vec<Value> = all["tools"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|tool| {
                    tool["name"]
                        .as_str()
                        .is_some_and(|name| READ_ONLY_TOOLS.contains(&name))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    all["tools"] = Value::Array(tools);
    if let Some(tail) = all["tools"]
        .as_array_mut()
        .and_then(|list| list.iter_mut().find(|tool| tool["name"] == "session_tail"))
    {
        tail["inputSchema"]["required"] = json!(["session"]);
        tail["inputSchema"]["properties"]["session"]["description"] = json!("Session id or unique prefix.");
    }
    // The read-only server has no bound session, so the bridge read names one.
    if let Some(context) = all["tools"]
        .as_array_mut()
        .and_then(|list| list.iter_mut().find(|tool| tool["name"] == "session_context"))
    {
        context["inputSchema"]["properties"]["session"] = json!({
            "type": "string",
            "description": "Session id or unique prefix; required because this server has no bound session."
        });
        context["inputSchema"]["required"] = json!(["session"]);
    }
    all
}

/// Returns the MCP `tools/list` result.
pub fn definitions() -> Value {
    let mut definitions = json!({
        "tools": [
            {
                "name": "fleet_status",
                "description": "Read the node snapshot: supervisor, projects, capacity, inbox and sessions.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Restrict the snapshot to one project."}
                    }
                }
            },
            {
                "name": "fleet_dashboard",
                "description": "Read a compact Markdown + ASCII fleet dashboard: supervisor uptime, worker slots, CPU/RAM/disk gauges, per-project job counts and open inbox.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Restrict the snapshot to one project."}
                    }
                },
                "_meta": {
                    "ui": {"resourceUri": "ui://stackspirit/fleet-status"},
                    "com.google.antigravity/ui": {
                        "entrypoints": [
                            {"type": "aux_pane", "title": "StackSpirit"},
                            {"type": "global", "title": "StackSpirit"}
                        ]
                    }
                }
            },
            {
                "name": "fleet_ui_state",
                "description": "App-only live refresh for the fleet-status MCP App: snapshot, capacity, queue and open inbox in one read-only call.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Restrict the state to one project."}
                    }
                },
                "_meta": {"ui": {"visibility": ["app"]}}
            },
            {
                "name": "fleet_queue",
                "description": "List queued and waiting jobs across the fleet.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Restrict to one project."},
                        "state": {"type": "string", "description": "Restrict to one job state."}
                    }
                }
            },
            {
                "name": "inbox_list",
                "description": "List open inbox questions and approvals.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Restrict to one project."},
                        "all": {"type": "boolean", "description": "Include answered and dismissed items."}
                    }
                }
            },
            {
                "name": "capacity_report",
                "description": "Read the measured capacity report, target, brakes, estimates and waiting jobs.",
                "inputSchema": {"type": "object", "properties": {}}
            },
            {
                "name": "session_tail",
                "description": "Read recent events of a session.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "session": {"type": "string", "description": "Session id or unique prefix; defaults to this server's session."},
                        "after_seq": {"type": "integer", "minimum": 0, "description": "Return events after this sequence number."},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "Maximum events (default 50)."}
                    }
                }
            },
            {
                "name": "inbox_answer",
                "description": "Answer an open inbox item and resolve its parked job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string", "description": "Inbox id or unique prefix."},
                        "answer": {"type": "string", "description": "The owner's answer."}
                    },
                    "required": ["id", "answer"]
                }
            },
            {
                "name": "job_add",
                "description": "Add a job from a NewJob document and write its brief.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string", "description": "Project name; defaults to the session's project."},
                        "id": {"type": "string"},
                        "title": {"type": "string"},
                        "kind": {"type": "string", "enum": ["plan", "spec", "build", "test", "verify", "fix", "merge", "docs", "research", "promote", "release", "decision"]},
                        "role": {"type": "string", "enum": ["planner", "keeper", "worker", "verifier"]},
                        "profile": {"type": "string"},
                        "needs": {"type": "array", "items": {"type": "string"}},
                        "owns": {"type": "array", "items": {"type": "string"}},
                        "reads": {"type": "array", "items": {"type": "string"}},
                        "gates": {"type": "array", "items": {"type": "object"}},
                        "priority": {"type": "integer"},
                        "loop": {"type": "object"},
                        "brief_text": {"type": "string"}
                    },
                    "required": ["id", "title", "kind", "role"]
                }
            },
            {
                "name": "job_pause",
                "description": "Park a non-terminal job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job": {"type": "string"},
                        "project": {"type": "string", "description": "Project name; inferred from the session or the job id."},
                        "reason": {"type": "string"}
                    },
                    "required": ["job"]
                }
            },
            {
                "name": "job_retry",
                "description": "Retry a failed, stalled or parked job.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "job": {"type": "string"},
                        "project": {"type": "string", "description": "Project name; inferred from the session or the job id."}
                    },
                    "required": ["job"]
                }
            },
            {
                "name": "capacity_set",
                "description": "Set the worker target, recording the MCP surface as the actor.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": {"type": "integer", "minimum": 0},
                        "mode": {"type": "string", "enum": ["auto", "fixed"]},
                        "override": {"type": "boolean", "description": "Accept a target above the advice."},
                        "reason": {"type": "string"}
                    }
                }
            },
            {
                "name": "tunnel_open",
                "description": "Open a managed SSH tunnel. Only the control machine can do this.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "remote_port": {"type": "integer", "minimum": 1, "maximum": 65535},
                        "local_port": {"type": "integer", "minimum": 1, "maximum": 65535},
                        "host": {"type": "string", "description": "Remote host (default 127.0.0.1)."}
                    },
                    "required": ["name", "remote_port"]
                }
            },
            {
                "name": "tunnel_close",
                "description": "Close one managed SSH tunnel. Only the control machine can do this.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"]
                }
            },
            {
                "name": "secret_request",
                "description": "Start a one-time paste page for a secret and return its URL and expiry. The value is never returned.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"]
                }
            },
            {
                "name": "session_handoff",
                "description": "Start an asynchronous capsule handoff for a session. Returns status pending with a pending_id immediately; call session_handoff again with that pending_id until status is ready (capsule_id, at_seq) or failed. Passing wait true keeps the older synchronous response.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "session": {"type": "string", "description": "Defaults to this server's session."},
                        "reason": {"type": "string", "description": "Why the handoff is being written."},
                        "pending_id": {"type": "string", "description": "Poll an in-flight handoff started by an earlier call. Polling is read-only and starts no new capsule."},
                        "wait": {"type": "boolean", "description": "Wait for the capsule and return it synchronously (default false)."}
                    }
                }
            },
            {
                "name": "session_resume",
                "description": "One-call resume: optionally take the session over, and return the bounded, secret-free session context (title, open items, last turns, earlier summary), owner and lease. An idle owner is taken over in one step; a mid-turn owner returns active_turn_requires_stop unless stop_active is true, and a mid-turn external surface that cannot be stopped is refused with active_turn_not_stoppable. With stop_active the running turn is aborted and awaited (up to 10 s) before the lease is taken; if it does not stop, active_turn_not_stopped is returned and the lease is untouched.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "session": {"type": "string", "description": "Defaults to this server's session."},
                        "surface": {"type": "string", "description": "Surface id to acquire on takeover."},
                        "takeover": {"type": "boolean", "description": "Take the lease from a live surface."},
                        "stop_active": {"type": "boolean", "description": "With takeover: cleanly abort the owner's running turn (OpenCode and other stoppable surfaces), wait for it to stop, then acquire."},
                        "turns": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Recent turns in the bounded context (default 20, at most 50)."}
                    }
                }
            },
            {
                "name": "session_context",
                "description": "Read-only refresh of the bounded, secret-free continuity capsule (session_resume already returns it): title, project, open items, the last N turns and a summary of earlier turns.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "turns": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Recent turns to include (default 20, at most 50)."}
                    }
                }
            },
            {
                "name": "session_append",
                "description": "Append to the bound session. Prefer one turn-pair call per exchange: user_text plus assistant_text (or turns: [{role, text}]). A single {role, text} still works. Per-entry keys are derived from idempotency_key, so a repeat with the same key stores nothing new. Records this surface as actor and origin.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "role": {"type": "string", "enum": ["user", "assistant", "note"], "description": "What is being appended (default note)."},
                        "text": {"type": "string", "maxLength": 16000, "description": "Text of a single turn or note (use instead of user_text/assistant_text/turns)."},
                        "user_text": {"type": "string", "maxLength": 16000, "description": "Turn pair: the user's message."},
                        "assistant_text": {"type": "string", "maxLength": 16000, "description": "Turn pair: your reply, appended after user_text."},
                        "turns": {"type": "array", "minItems": 1, "maxItems": 20, "description": "Ordered turns appended in one call.", "items": {"type": "object", "properties": {"role": {"type": "string", "enum": ["user", "assistant", "note"]}, "text": {"type": "string", "maxLength": 16000}}, "required": ["role", "text"]}},
                        "idempotency_key": {"type": "string", "minLength": 1, "maxLength": 128, "pattern": "^[A-Za-z0-9._:-]+$", "description": "Caller-chosen key; retries with the same key append once."},
                        "origin": {"type": "string", "maxLength": 128, "description": "Where the text came from, for example claude-desktop (default mcp:<surface>)."}
                    },
                    "required": ["idempotency_key"]
                }
            },
            {
                "name": "session_compact",
                "description": "Compact the session: keep the protected header and the last keep_turns turns verbatim and fold every older turn into one cumulative rolling capsule (trigger compact) that supersedes any earlier compaction. Secrets are redacted and the raw log is preserved. Call this tool directly when asked to compact the session; do NOT call session_resume with takeover just to compact, because takeover steals the writer lease from the surface the owner is using. Needs the live lease of the surface this server is bound to.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "session": {"type": "string", "description": "Defaults to this server's session; only the bound session may be compacted."},
                        "keep_turns": {"type": "integer", "minimum": 0, "maximum": 1000, "description": "Recent turns kept verbatim (default 12)."}
                    }
                }
            },
            {
                "name": "brain_recall",
                "description": "Read-only: recall from the shared Brain (Hindsight memories and mental model when installed, plus local index matches). Secret-redacted. Available to orchestrators and workers.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "What to recall."},
                        "scope": {"type": "string", "description": "`global` or a project name (default: this session's project brain)."},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "Most hits (default 8)."}
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "brain_retain",
                "description": "Write to the shared Brain. Orchestrator/interactive surfaces only; workers are read-only. Decisions and facts also update the hot-tier DECISIONS.md / MEMORY.md. Needs the live lease.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "content": {"type": "string", "description": "What to retain (secrets are redacted)."},
                        "scope": {"type": "string", "description": "`global` or a project name."},
                        "kind": {"type": "string", "enum": ["note", "decision", "fact"], "description": "Default note."}
                    },
                    "required": ["content"]
                }
            },
            {
                "name": "brain_reflect",
                "description": "Refresh the Brain's standing mental model (Hindsight reflect, else a local digest). Orchestrator/interactive surfaces only. Needs the live lease.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scope": {"type": "string", "description": "`global` or a project name."}
                    }
                }
            }
        ]
    });
    // Built apart from the big literal: one `json!` this large hits the macro recursion limit.
    if let Some(tools) = definitions["tools"].as_array_mut() {
        tools.extend(parking_definitions());
        tools.extend(super::workspace::definitions());
        tools.push(harness_capabilities_definition());
    }
    definitions
}

/// Returns the `harness_capabilities` definition.
fn harness_capabilities_definition() -> Value {
    json!({
        "name": "harness_capabilities",
        "description": "Read-only: the per-harness surface and Home capability matrix. Each record gives placement (local + home, or local_surface_only), remote_chat_mode (native_http_sse, mcp_surface_only or ssh_pty), supports (streaming, stop_mid_turn, image_attachments, survives_laptop_sleep) and how_to_connect. Pass `id` for one harness; omit it to list all.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Harness id, e.g. opencode, antigravity, claude-code, codex. Omit to list every harness."}
            }
        }
    })
}

/// Returns the `session_release` and `orchestrator_move` definitions.
fn parking_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "session_release",
            "description": "Release this surface's own session lease without moving the host. Idempotent: released is false when the lease is already gone or another surface holds it (which is never touched).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": {"type": "string", "description": "Defaults to this server's session."}
                }
            }
        }),
        json!({
            "name": "orchestrator_move",
            "description": "Park or hand off the session: move the session's orchestrator host to target (\"home\" or a node name), optionally write a clean switch capsule first (hand_off, default true), then release this surface's lease so the target takes over. An offline target returns node_offline and changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "\"home\" or a node name."},
                    "hand_off": {"type": "boolean", "description": "Write a switch capsule before moving (default true)."},
                    "keep_running": {"type": "boolean", "description": "Keep this surface's lease instead of releasing it (default false)."},
                    "session": {"type": "string", "description": "Defaults to this server's session."}
                },
                "required": ["target"]
            }
        }),
    ]
}

/// Handles one `tools/call` request.
pub fn call(backend: &Backend<'_>, name: &str, arguments: &Value) -> Value {
    match backend.call(name, arguments) {
        // The dashboard is Markdown for a model to read plus the structured live state.
        Ok(value) if name == "fleet_dashboard" => dashboard_success(&value),
        Ok(value) if name == "fleet_ui_state" => super::dashboard::ui_state_result(value),
        Ok(value) => tool_success(&value),
        Err(error) => tool_failure(&error),
    }
}

/// Splits the backend's `{markdown, state}` dashboard value into the MCP envelope.
fn dashboard_success(value: &Value) -> Value {
    let markdown = value["markdown"].as_str().unwrap_or_default();
    super::dashboard::dashboard_result(markdown, value["state"].clone())
}

/// Wraps a successful value in the MCP content envelope.
fn tool_success(value: &Value) -> Value {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": false,
    })
}

/// Wraps a tool error in the MCP content envelope.
fn tool_failure(error: &ToolError) -> Value {
    json!({
        "content": [{"type": "text", "text": error.to_string()}],
        "isError": true,
    })
}
