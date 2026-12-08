//! Tolerant v1 SSE framing and OpenCode event parsing.
//!
//! The `ss-43` live probe pinned the pinned sidecar's v1 envelope, event names and
//! `message.part.updated`/`message.part.delta` shapes. It could not pin the runtime
//! cadence or the `session.idle` ordering without a model turn, so the production
//! transport still keeps live text behind [`StreamSupport::Unpinned`] and uses the final
//! message response. The parser and pump are exercised against the pinned shape so the
//! adapter can be enabled after the owner verification.

use serde_json::Value;

/// Why the production transport reports `streaming_supported: false`.
pub const STREAM_UNPROVEN_REASON: &str = "the pinned sidecar schema and event names are recorded, but the runtime cadence and ordering of message.part.updated, message.part.delta and session.idle remain unproven without a model turn; live text is disabled and the final message response is used";

/// Whether the endpoint's live event stream is proven and enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamSupport {
    /// The v1 SSE frames are pinned by probe evidence.
    Pinned,
    /// The frames are not pinned. The reason is safe to show and never a URL/path.
    Unpinned {
        /// Why live text is disabled.
        reason: String,
    },
}

impl Default for StreamSupport {
    fn default() -> Self {
        Self::Unpinned {
            reason: STREAM_UNPROVEN_REASON.to_owned(),
        }
    }
}

impl StreamSupport {
    /// Returns true only for pinned evidence.
    #[must_use]
    pub const fn is_supported(&self) -> bool {
        matches!(self, Self::Pinned)
    }

    /// Returns the honest reason when streaming is disabled.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Pinned => None,
            Self::Unpinned { reason } => Some(reason),
        }
    }
}

/// One decoded SSE frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseFrame {
    /// The optional SSE `event:` field. The JSON `type` is authoritative.
    pub event: Option<String>,
    /// The concatenated `data:` lines.
    pub data: String,
}

/// A line-oriented SSE parser.
///
/// It accepts split chunks, comments, multi-line data and unknown fields, ignores
/// unknown event types and never panics on malformed input.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
    event: Option<String>,
}

impl SseParser {
    /// Creates an empty parser.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds bytes and returns every complete frame.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            let line = &line[..line.len().saturating_sub(1)];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let line = String::from_utf8_lossy(line);
            if let Some(frame) = self.push_line(&line) {
                frames.push(frame);
            }
        }
        frames
    }

    /// Flushes a pending data frame at end of stream.
    pub fn flush(&mut self) -> Option<SseFrame> {
        self.dispatch()
    }

    fn push_line(&mut self, line: &str) -> Option<SseFrame> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            // A comment is a heartbeat or a keepalive. It still proves liveness.
            return None;
        }
        let (field, value) = line.split_once(':').map_or((line, ""), |(field, value)| {
            (field, value.strip_prefix(' ').unwrap_or(value))
        });
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data_lines.push(value.to_owned()),
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseFrame> {
        if self.data_lines.is_empty() {
            self.event = None;
            return None;
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        Some(SseFrame {
            event: self.event.take(),
            data,
        })
    }
}

/// The proven fields of a native assistant message update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineMessageUpdate {
    /// Native message id; safe to use as a chat message id.
    pub id: String,
    /// Native role, normally `assistant`.
    pub role: String,
    /// Native session id, core-only.
    pub session_id: Option<String>,
    /// True when `info.error` is non-null.
    pub has_error: bool,
    /// Provider status code carried in `info.error`, when any.
    pub error_status: Option<u16>,
}

/// The proven fields of one native text part update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnginePartUpdate {
    /// Native part id.
    pub id: String,
    /// Native message id.
    pub message_id: String,
    /// Native session id, core-only.
    pub session_id: Option<String>,
    /// Cumulative text, when the frame carries it.
    pub text: Option<String>,
    /// A delta-only field, when the frame carries it.
    pub delta: Option<String>,
}

/// The provider action OpenCode attaches to a retry status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRetryAction {
    /// Stable reason such as `free_tier_limit`.
    pub reason: String,
    /// Short title for the notice.
    pub title: String,
    /// Calm provider message.
    pub message: String,
    /// Provider id.
    pub provider: String,
}

/// The parsed `session.status` union from OpenCode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineSessionStatus {
    /// The session is idle.
    Idle,
    /// The session is running a turn.
    Busy,
    /// The session is waiting to retry the turn.
    Retry {
        /// 0-based attempt counter.
        attempt: u32,
        /// Provider message.
        message: String,
        /// Epoch milliseconds of the next attempt, when reported.
        next: Option<u64>,
        /// Provider action, when reported.
        action: Option<EngineRetryAction>,
    },
}

/// One parsed OpenCode event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    /// The SSE stream connected.
    ServerConnected,
    /// A roughly 10 s liveness heartbeat. It carries no chat text.
    ServerHeartbeat,
    /// A session metadata change.
    SessionUpdated {
        /// Native session id, when present.
        session_id: Option<String>,
    },
    /// The session activity state from `session.status`.
    SessionStatus {
        /// Native session id, when present.
        session_id: Option<String>,
        /// The parsed idle/busy/retry status, or `None` for an unknown shape.
        status: Option<EngineSessionStatus>,
    },
    /// An assistant or user message update.
    MessageUpdated {
        /// The proven message fields.
        message: EngineMessageUpdate,
    },
    /// One text part update with cumulative text.
    MessagePartUpdated {
        /// The proven part fields.
        part: EnginePartUpdate,
    },
    /// One additive text delta from the pinned `message.part.delta` event.
    ///
    /// The runtime cadence is not pinned; the pump deliberately ignores this event and
    /// relies on cumulative `message.part.updated` plus the idle log backfill.
    MessagePartDelta {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Native message id.
        message_id: String,
        /// Native part id.
        part_id: String,
        /// The field the delta applies to; only `text` is relevant.
        field: String,
        /// The additive text.
        delta: String,
    },
    /// One part was removed.
    MessagePartRemoved {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Native message id.
        message_id: String,
    },
    /// The session became idle.
    SessionIdle {
        /// Native session id, core-only.
        session_id: String,
    },
    /// The session failed.
    SessionError {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Provider status code, when present.
        error_status: Option<u16>,
    },
    /// A tool part changed (pending, running, completed or error).
    ToolPartUpdated {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Native message id.
        message_id: String,
    },
    /// OpenCode asks for a tool permission. The owner answers it in the chat card.
    PermissionAsked {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Native request id (`per_...`), when present.
        id: Option<String>,
        /// The requested action.
        permission: String,
        /// The requested patterns, raw; the mapper redacts them.
        patterns: Vec<String>,
    },
    /// A permission request was answered.
    PermissionReplied {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Native request id, when present.
        id: Option<String>,
    },
    /// A 2.x execution ended (`session.execution.succeeded` or `.interrupted`). It is
    /// the v2 counterpart of `session.idle`, which 2.x marks deprecated.
    ExecutionEnded {
        /// Native session id, when present.
        session_id: Option<String>,
    },
    /// A 2.x step or execution failed with a typed error (for example `provider.quota`).
    TurnFailed {
        /// Native session id, when present.
        session_id: Option<String>,
        /// The assistant message the failure belongs to, when the event names one.
        message_id: Option<String>,
        /// The engine's typed reason, when present.
        kind: Option<String>,
        /// Provider status code, when present.
        status: Option<u16>,
        /// True for `session.execution.failed`, which ends the turn by itself.
        ends_turn: bool,
    },
    /// A 2.x `session.model.selected`: the seat's model changed.
    ModelSelected {
        /// Native session id, when present.
        session_id: Option<String>,
        /// Provider id.
        provider: String,
        /// Provider-native model id.
        model: String,
    },
    /// An unknown or unsupported event, ignored by the pump.
    Unknown,
}

impl EngineEvent {
    /// Returns the native session id used for routing, when the frame carries one.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::MessageUpdated { message } => message.session_id.as_deref(),
            Self::MessagePartUpdated { part } => part.session_id.as_deref(),
            Self::MessagePartDelta { session_id, .. }
            | Self::MessagePartRemoved { session_id, .. }
            | Self::SessionUpdated { session_id }
            | Self::SessionStatus { session_id, .. }
            | Self::SessionError { session_id, .. }
            | Self::ToolPartUpdated { session_id, .. }
            | Self::PermissionReplied { session_id, .. }
            | Self::PermissionAsked { session_id, .. }
            | Self::ExecutionEnded { session_id }
            | Self::TurnFailed { session_id, .. }
            | Self::ModelSelected { session_id, .. } => session_id.as_deref(),
            Self::SessionIdle { session_id } => Some(session_id),
            Self::ServerConnected | Self::ServerHeartbeat | Self::Unknown => None,
        }
    }
}

/// Parses one SSE frame into an [`EngineEvent`].
#[must_use]
pub fn parse_engine_event(frame: &SseFrame) -> EngineEvent {
    let Ok(document) = serde_json::from_str::<Value>(frame.data.trim()) else {
        return EngineEvent::Unknown;
    };
    let Some(kind) = document.get("type").and_then(Value::as_str) else {
        return EngineEvent::Unknown;
    };
    // 1.x carries the payload in `properties`; the 2.x envelope
    // `{id, created, type, location, data}` carries it in `data`.
    let properties = document
        .get("properties")
        .or_else(|| document.get("data"))
        .unwrap_or(&Value::Null);
    if let Some(event) = parse_v2_event(kind, properties) {
        return event;
    }
    match kind {
        "server.connected" => EngineEvent::ServerConnected,
        "server.heartbeat" => EngineEvent::ServerHeartbeat,
        "session.updated" => EngineEvent::SessionUpdated {
            session_id: session_id(properties).map(str::to_owned),
        },
        "session.status" => {
            let status = properties
                .get("status")
                .or_else(|| properties.get("data").and_then(|data| data.get("status")))
                .and_then(parse_session_status);
            EngineEvent::SessionStatus {
                session_id: session_id(properties).map(str::to_owned),
                status,
            }
        }
        "message.updated" => message_updated(properties),
        "message.part.updated" => message_part_updated(properties),
        "message.part.delta" => message_part_delta(properties),
        "message.part.removed" => {
            let part = properties.get("part").unwrap_or(properties);
            let Some(message_id) = text(part, "messageID") else {
                return EngineEvent::Unknown;
            };
            EngineEvent::MessagePartRemoved {
                session_id: session_id(part).map(str::to_owned),
                message_id: message_id.to_owned(),
            }
        }
        "session.idle" => {
            let Some(session_id) = session_id(properties) else {
                return EngineEvent::Unknown;
            };
            EngineEvent::SessionIdle {
                session_id: session_id.to_owned(),
            }
        }
        "session.error" => EngineEvent::SessionError {
            session_id: session_id(properties).map(str::to_owned),
            error_status: properties.get("error").and_then(error_status),
        },
        "permission.asked" | "permission.updated" => permission_asked(properties),
        "permission.replied" => EngineEvent::PermissionReplied {
            session_id: session_id(properties).map(str::to_owned),
            id: permission_id(properties),
        },
        _ => EngineEvent::Unknown,
    }
}

/// Maps the 2.x dotted session events. Returns `None` for a type the 1.x table handles.
fn parse_v2_event(kind: &str, data: &Value) -> Option<EngineEvent> {
    let session = || session_id(data).map(str::to_owned);
    let assistant = || text(data, "assistantMessageID");
    let event = match kind {
        "session.execution.started" => EngineEvent::SessionStatus {
            session_id: session(),
            status: Some(EngineSessionStatus::Busy),
        },
        "session.execution.succeeded" | "session.execution.interrupted" => {
            EngineEvent::ExecutionEnded {
                session_id: session(),
            }
        }
        "session.execution.failed" | "session.step.failed" => {
            let error = data.get("error");
            EngineEvent::TurnFailed {
                session_id: session(),
                message_id: assistant().map(str::to_owned),
                kind: error
                    .and_then(|error| text(error, "type"))
                    .map(|kind| kind.chars().take(64).collect()),
                status: error.and_then(error_status),
                ends_turn: kind == "session.execution.failed",
            }
        }
        // A new assistant message starts with its step; reasoning also proves one exists.
        "session.step.started" | "session.reasoning.started" => {
            let id = assistant()?;
            EngineEvent::MessageUpdated {
                message: EngineMessageUpdate {
                    id: id.to_owned(),
                    role: "assistant".to_owned(),
                    session_id: session(),
                    has_error: false,
                    error_status: None,
                },
            }
        }
        "session.text.delta" | "session.text.ended" => {
            let message_id = assistant()?;
            let ordinal = data.get("ordinal").and_then(Value::as_u64).unwrap_or(0);
            let ended = kind == "session.text.ended";
            let body = text(data, if ended { "text" } else { "delta" });
            EngineEvent::MessagePartUpdated {
                part: EnginePartUpdate {
                    id: format!("text-{ordinal}"),
                    message_id: message_id.to_owned(),
                    session_id: session(),
                    text: if ended {
                        Some(body.unwrap_or_default().to_owned())
                    } else {
                        None
                    },
                    delta: if ended { None } else { body.map(str::to_owned) },
                },
            }
        }
        "session.tool.input.started"
        | "session.tool.called"
        | "session.tool.success"
        | "session.tool.failed" => EngineEvent::ToolPartUpdated {
            session_id: session(),
            message_id: assistant()?.to_owned(),
        },
        "session.retry.scheduled" => EngineEvent::SessionStatus {
            session_id: session(),
            status: Some(EngineSessionStatus::Retry {
                attempt: data
                    .get("attempt")
                    .and_then(Value::as_u64)
                    .and_then(|attempt| u32::try_from(attempt).ok())
                    .unwrap_or(0),
                message: data
                    .get("error")
                    .and_then(|error| text(error, "message"))
                    .unwrap_or_default()
                    .to_owned(),
                next: data.get("at").and_then(Value::as_u64),
                action: None,
            }),
        },
        "session.model.selected" => {
            let model = data.get("model")?;
            EngineEvent::ModelSelected {
                session_id: session(),
                provider: text(model, "providerID")?.to_owned(),
                model: text(model, "id")?.to_owned(),
            }
        }
        _ => return None,
    };
    Some(event)
}

/// Parses the `SessionStatus` object OpenCode sends inside `session.status` and
/// `GET /session/status`. Unknown shapes are `None`; callers ignore them rather than
/// clearing a live retry.
#[must_use]
pub fn parse_session_status(value: &Value) -> Option<EngineSessionStatus> {
    match text(value, "type")? {
        "idle" => Some(EngineSessionStatus::Idle),
        "busy" => Some(EngineSessionStatus::Busy),
        "retry" => Some(EngineSessionStatus::Retry {
            attempt: value
                .get("attempt")
                .and_then(Value::as_u64)
                .and_then(|attempt| u32::try_from(attempt).ok())
                .unwrap_or(0),
            message: text(value, "message").unwrap_or_default().to_owned(),
            next: value.get("next").and_then(Value::as_u64),
            action: value.get("action").and_then(parse_retry_action),
        }),
        _ => None,
    }
}

fn parse_retry_action(value: &Value) -> Option<EngineRetryAction> {
    value.as_object()?;
    Some(EngineRetryAction {
        reason: text(value, "reason").unwrap_or_default().to_owned(),
        title: text(value, "title").unwrap_or_default().to_owned(),
        message: text(value, "message").unwrap_or_default().to_owned(),
        provider: text(value, "provider").unwrap_or_default().to_owned(),
    })
}

fn message_updated(properties: &Value) -> EngineEvent {
    let info = properties.get("info").unwrap_or(properties);
    let Some(id) = text(info, "id") else {
        return EngineEvent::Unknown;
    };
    let role = text(info, "role").unwrap_or_default();
    let has_error = info.get("error").is_some_and(|error| !error.is_null());
    let error_status = if has_error {
        info.get("error").and_then(error_status)
    } else {
        None
    };
    EngineEvent::MessageUpdated {
        message: EngineMessageUpdate {
            id: id.to_owned(),
            role: role.to_owned(),
            session_id: session_id(info).map(str::to_owned),
            has_error,
            error_status,
        },
    }
}

fn permission_asked(properties: &Value) -> EngineEvent {
    let patterns = properties
        .get("patterns")
        .or_else(|| properties.get("resources"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    EngineEvent::PermissionAsked {
        session_id: session_id(properties).map(str::to_owned),
        id: permission_id(properties),
        permission: text(properties, "permission")
            .or_else(|| text(properties, "action"))
            .or_else(|| text(properties, "type"))
            .unwrap_or("permission")
            .to_owned(),
        patterns,
    }
}

fn permission_id(properties: &Value) -> Option<String> {
    text(properties, "requestID")
        .or_else(|| text(properties, "permissionID"))
        .or_else(|| text(properties, "id"))
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn message_part_updated(properties: &Value) -> EngineEvent {
    let part = properties.get("part").unwrap_or(properties);
    if part.get("type").and_then(Value::as_str) == Some("tool") {
        let Some(message_id) = text(part, "messageID") else {
            return EngineEvent::Unknown;
        };
        return EngineEvent::ToolPartUpdated {
            session_id: session_id(part).map(str::to_owned),
            message_id: message_id.to_owned(),
        };
    }
    if part.get("type").and_then(Value::as_str) != Some("text") {
        return EngineEvent::Unknown;
    }
    let Some(id) = text(part, "id") else {
        return EngineEvent::Unknown;
    };
    let Some(message_id) = text(part, "messageID") else {
        return EngineEvent::Unknown;
    };
    let delta = text(properties, "delta").or_else(|| text(part, "delta"));
    EngineEvent::MessagePartUpdated {
        part: EnginePartUpdate {
            id: id.to_owned(),
            message_id: message_id.to_owned(),
            session_id: session_id(part).map(str::to_owned),
            text: text(part, "text").map(str::to_owned),
            delta: delta.map(str::to_owned),
        },
    }
}

fn message_part_delta(properties: &Value) -> EngineEvent {
    let Some(message_id) = text(properties, "messageID") else {
        return EngineEvent::Unknown;
    };
    let Some(part_id) = text(properties, "partID").or_else(|| text(properties, "partId")) else {
        return EngineEvent::Unknown;
    };
    let Some(field) = text(properties, "field") else {
        return EngineEvent::Unknown;
    };
    EngineEvent::MessagePartDelta {
        session_id: session_id(properties).map(str::to_owned),
        message_id: message_id.to_owned(),
        part_id: part_id.to_owned(),
        field: field.to_owned(),
        delta: text(properties, "delta").unwrap_or_default().to_owned(),
    }
}

fn session_id(value: &Value) -> Option<&str> {
    text(value, "sessionID").or_else(|| text(value, "session_id"))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(crate) fn error_status(value: &Value) -> Option<u16> {
    match value {
        Value::Object(map) => {
            for key in ["statusCode", "status_code", "status", "code"] {
                if let Some(code) = map.get(key).and_then(Value::as_u64)
                    && (100..=599).contains(&code)
                {
                    return u16::try_from(code).ok();
                }
            }
            map.values().find_map(error_status)
        }
        Value::Array(items) => items.iter().find_map(error_status),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_handles_split_chunks_comments_and_multi_line_data() {
        let mut parser = SseParser::new();
        assert!(parser.push(b": keepalive\n\n").is_empty());
        let frames = parser.push(b"event: message\ndata: {\"type\":\"server.");
        assert!(frames.is_empty());
        let frames = parser.push(b"connected\",\n");
        assert!(frames.is_empty());
        let frames = parser.push(b"data: \"properties\":{}}\n\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event.as_deref(), Some("message"));
        assert!(frames[0].data.contains("server.connected"));
        assert_eq!(parse_engine_event(&frames[0]), EngineEvent::ServerConnected);
    }

    #[test]
    fn parser_ignores_unknown_fields_and_events() {
        let mut parser = SseParser::new();
        let frames =
            parser.push(b"id: 42\nretry: 500\ndata: {\"type\":\"mystery\",\"properties\":{}}\n\n");
        assert_eq!(frames.len(), 1);
        assert_eq!(parse_engine_event(&frames[0]), EngineEvent::Unknown);
        let frames = parser.push(b"data: not-json\n\n");
        assert_eq!(parse_engine_event(&frames[0]), EngineEvent::Unknown);
    }

    #[test]
    fn parser_reads_the_cumulative_text_part_shape() {
        let mut parser = SseParser::new();
        let frames = parser.push(
            br#"data: {"type":"message.part.updated","properties":{"part":{"id":"prt_1","messageID":"msg_1","sessionID":"ses_1","type":"text","text":"Hello"}}}

"#,
        );
        assert_eq!(frames.len(), 1);
        let event = parse_engine_event(&frames[0]);
        let EngineEvent::MessagePartUpdated { part } = event else {
            panic!("expected a part update: {event:?}");
        };
        assert_eq!(part.message_id, "msg_1");
        assert_eq!(part.session_id.as_deref(), Some("ses_1"));
        assert_eq!(part.text.as_deref(), Some("Hello"));
        assert_eq!(parse_engine_event(&frames[0]).session_id(), Some("ses_1"));
    }

    #[test]
    fn parser_maps_a_provider_error_in_message_updated() {
        let frame = SseFrame {
            event: None,
            data: r#"{"type":"message.updated","properties":{"info":{"id":"msg_1","role":"assistant","sessionID":"ses_1","error":{"statusCode":401}}}}"#.to_owned(),
        };
        let EngineEvent::MessageUpdated { message } = parse_engine_event(&frame) else {
            panic!("expected a message update");
        };
        assert!(message.has_error);
        assert_eq!(message.error_status, Some(401));
    }

    #[test]
    fn parser_reads_a_free_tier_session_status_retry() {
        let frame = SseFrame {
            event: None,
            data: r#"{"id":"evt_1","type":"session.status","properties":{"sessionID":"ses_1","status":{"type":"retry","attempt":2,"message":"AI_APICallError: Free usage limit reached","next":1763673600000,"action":{"reason":"free_tier_limit","title":"Free limit reached","message":"Subscribe to OpenCode Go","provider":"opencode"}}}}"#.to_owned(),
        };
        let EngineEvent::SessionStatus {
            session_id,
            status:
                Some(EngineSessionStatus::Retry {
                    attempt,
                    message,
                    next,
                    action,
                }),
        } = parse_engine_event(&frame)
        else {
            panic!("expected a retry status");
        };
        assert_eq!(session_id.as_deref(), Some("ses_1"));
        assert_eq!(attempt, 2);
        assert_eq!(message, "AI_APICallError: Free usage limit reached");
        assert_eq!(next, Some(1_763_673_600_000));
        let action = action.expect("the free-tier action");
        assert_eq!(action.reason, "free_tier_limit");
        assert_eq!(action.title, "Free limit reached");
        assert_eq!(action.message, "Subscribe to OpenCode Go");
        assert_eq!(action.provider, "opencode");
        assert_eq!(
            parse_engine_event(&frame).session_id(),
            Some("ses_1"),
            "the pump must route the status to its own session"
        );
    }

    #[test]
    fn parser_reads_idle_and_busy_statuses() {
        for (kind, expected) in [
            ("idle", EngineSessionStatus::Idle),
            ("busy", EngineSessionStatus::Busy),
        ] {
            let frame = SseFrame {
                event: None,
                data: format!(
                    r#"{{"type":"session.status","properties":{{"sessionID":"ses_1","status":{{"type":"{kind}"}}}}}}"#
                ),
            };
            assert_eq!(
                parse_engine_event(&frame),
                EngineEvent::SessionStatus {
                    session_id: Some("ses_1".to_owned()),
                    status: Some(expected),
                }
            );
        }
    }

    #[test]
    fn parser_reads_the_pinned_heartbeat_permission_and_delta_events() {
        let heartbeat = SseFrame {
            event: None,
            data: r#"{"id":"evt_1","type":"server.heartbeat","properties":{}}"#.to_owned(),
        };
        assert_eq!(parse_engine_event(&heartbeat), EngineEvent::ServerHeartbeat);

        let permission = SseFrame {
            event: None,
            data: r#"{"type":"permission.asked","properties":{"sessionID":"ses_1","permission":"write"}}"#.to_owned(),
        };
        assert_eq!(
            parse_engine_event(&permission),
            EngineEvent::PermissionAsked {
                session_id: Some("ses_1".to_owned()),
                id: None,
                permission: "write".to_owned(),
                patterns: Vec::new(),
            }
        );

        let delta = SseFrame {
            event: None,
            data: r#"{"type":"message.part.delta","properties":{"sessionID":"ses_1","messageID":"msg_1","partID":"prt_1","field":"text","delta":"lo"}}"#.to_owned(),
        };
        assert_eq!(
            parse_engine_event(&delta),
            EngineEvent::MessagePartDelta {
                session_id: Some("ses_1".to_owned()),
                message_id: "msg_1".to_owned(),
                part_id: "prt_1".to_owned(),
                field: "text".to_owned(),
                delta: "lo".to_owned(),
            }
        );
    }

    fn v2(kind: &str, data: &str) -> EngineEvent {
        parse_engine_event(&SseFrame {
            event: None,
            data: format!(
                r#"{{"id":"evt_1","created":1,"type":"{kind}","location":{{}},"data":{data}}}"#
            ),
        })
    }

    #[test]
    fn v2_envelope_reads_connected_and_unrouted_events() {
        assert_eq!(v2("server.connected", "{}"), EngineEvent::ServerConnected);
        assert_eq!(v2("skill.updated", "{}"), EngineEvent::Unknown);
    }

    #[test]
    fn v2_text_events_map_to_part_updates() {
        let EngineEvent::MessagePartUpdated { part } = v2(
            "session.text.delta",
            r#"{"sessionID":"ses_1","assistantMessageID":"msg_1","ordinal":1,"delta":"Hi"}"#,
        ) else {
            panic!("expected a part update");
        };
        assert_eq!(part.id, "text-1");
        assert_eq!(part.delta.as_deref(), Some("Hi"));
        assert_eq!(part.session_id.as_deref(), Some("ses_1"));
        let EngineEvent::MessagePartUpdated { part } = v2(
            "session.text.ended",
            r#"{"sessionID":"ses_1","assistantMessageID":"msg_1","ordinal":1,"text":"Hi there"}"#,
        ) else {
            panic!("expected a part update");
        };
        assert_eq!(part.text.as_deref(), Some("Hi there"));
    }

    #[test]
    fn v2_failure_model_and_execution_events_are_typed() {
        assert_eq!(
            v2(
                "session.step.failed",
                r#"{"sessionID":"ses_1","assistantMessageID":"msg_1","error":{"type":"provider.quota","message":"x","status":429}}"#
            ),
            EngineEvent::TurnFailed {
                session_id: Some("ses_1".to_owned()),
                message_id: Some("msg_1".to_owned()),
                kind: Some("provider.quota".to_owned()),
                status: Some(429),
                ends_turn: false,
            }
        );
        assert_eq!(
            v2(
                "session.model.selected",
                r#"{"sessionID":"ses_1","model":{"id":"m","providerID":"p"}}"#
            ),
            EngineEvent::ModelSelected {
                session_id: Some("ses_1".to_owned()),
                provider: "p".to_owned(),
                model: "m".to_owned(),
            }
        );
        assert_eq!(
            v2("session.execution.succeeded", r#"{"sessionID":"ses_1"}"#),
            EngineEvent::ExecutionEnded {
                session_id: Some("ses_1".to_owned())
            }
        );
    }

    #[test]
    fn v2_permission_events_read_action_resources_and_request_id() {
        assert_eq!(
            v2(
                "permission.asked",
                r#"{"id":"per_42","sessionID":"ses_1","action":"bash","resources":["git status"]}"#
            ),
            EngineEvent::PermissionAsked {
                session_id: Some("ses_1".to_owned()),
                id: Some("per_42".to_owned()),
                permission: "bash".to_owned(),
                patterns: vec!["git status".to_owned()],
            }
        );
        assert_eq!(
            v2(
                "permission.replied",
                r#"{"sessionID":"ses_1","requestID":"per_42","reply":"always"}"#
            ),
            EngineEvent::PermissionReplied {
                session_id: Some("ses_1".to_owned()),
                id: Some("per_42".to_owned()),
            }
        );
    }

    #[test]
    fn unpinned_stream_support_is_default_and_honest() {
        let support = StreamSupport::default();
        assert!(!support.is_supported());
        let reason = support.reason().unwrap();
        assert!(reason.contains("unproven"));
        assert!(!reason.contains("127.0.0.1"));
        assert!(!reason.contains('/'));
    }
}
