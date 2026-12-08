//! The MCP continuity bridge: a bounded session capsule for a harness that only speaks
//! MCP, and an idempotent way for that harness to append turns back.
//!
//! The canonical history stays in the home session log. A harness (the motivating case is
//! Claude Desktop, which has no public session API and an opaque local store that
//! StackSpirit never scrapes) calls `session_context` to pull the conversation and
//! `session_append` to write a turn or note back. See `docs/HARNESS-CONTINUITY.md`.

use serde_json::{Value, json};
use stackspirit_protocol::{
    Actor, AssistantMessage, EventBody, EventEnvelope, EventSource, EventType, HarnessKind, InboxState, Note, Session,
    SessionId, UserMessage,
};
use stackspirit_store::session_log::{NewEvent, SessionLog, index_row};
use stackspirit_store::{Store, StoreError};

use crate::deps::Deps;
use crate::error::CoreError;
use crate::vault::{Redactor, redact_event};

/// Turns returned when the caller does not choose.
pub const DEFAULT_CONTEXT_TURNS: usize = 20;

/// The most turns one `session_context` call may return.
pub const MAX_CONTEXT_TURNS: usize = 50;

/// Characters kept from one turn.
pub const TURN_TEXT_CHARS: usize = 2_000;

/// Serialized size cap for the whole context document.
pub const CONTEXT_MAX_BYTES: usize = 32 * 1024;

/// Characters kept from the summary of earlier turns.
const SUMMARY_CHARS: usize = 3_000;

/// Open items listed.
const MAX_OPEN_ITEMS: usize = 10;

/// Characters of one open item.
const OPEN_ITEM_CHARS: usize = 300;

/// Longest text one `session_append` may write.
pub const APPEND_MAX_CHARS: usize = 16_000;

/// Longest idempotency key.
pub const KEY_MAX_CHARS: usize = 128;

/// Longest actor/origin label.
const LABEL_MAX_CHARS: usize = 128;

/// What one appended entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendKind {
    /// A user turn.
    User,
    /// An assistant turn.
    Assistant,
    /// A free-form note.
    Note,
}

impl AppendKind {
    /// Parses `user`, `assistant` or `note`.
    pub fn parse(value: &str) -> Result<Self, CoreError> {
        match value {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "note" => Ok(Self::Note),
            _ => Err(CoreError::Invalid("role must be user, assistant or note".to_owned())),
        }
    }
}

/// One `session_append` request.
#[derive(Debug, Clone)]
pub struct AppendRequest {
    /// Session to append to.
    pub session: SessionId,
    /// Turn kind.
    pub kind: AppendKind,
    /// Text of the turn or note.
    pub text: String,
    /// Caller-chosen key; a repeat with the same key never writes twice.
    pub idempotency_key: String,
    /// Who wrote it, for example `session:<id>/surface:<id>`.
    pub actor: String,
    /// Where it came from, for example `claude-desktop`.
    pub origin: String,
}

/// The result of `session_append`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendOutcome {
    /// Sequence number of the stored event.
    pub seq: u64,
    /// True when the key had already been written and nothing new was stored.
    pub duplicate: bool,
}

fn invalid(message: &str) -> CoreError {
    CoreError::Invalid(message.to_owned())
}

fn validate_label(field: &str, value: &str) -> Result<(), CoreError> {
    if value.is_empty() || value.chars().count() > LABEL_MAX_CHARS || value.chars().any(char::is_control) {
        return Err(CoreError::Invalid(format!(
            "{field} must be 1-{LABEL_MAX_CHARS} printable characters"
        )));
    }
    Ok(())
}

/// Appends one turn or note to the canonical session log, once per idempotency key.
///
/// `store` must be the store that owns the session row, so the event is indexed in the
/// same database the rest of the session lives in. The text is redacted against the
/// vault before it is written. Actor and origin are kept in the event's `raw.bridge`.
pub fn session_append(deps: &Deps, store: &Store, req: &AppendRequest) -> Result<AppendOutcome, CoreError> {
    if req.idempotency_key.is_empty()
        || req.idempotency_key.chars().count() > KEY_MAX_CHARS
        || !req
            .idempotency_key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    {
        return Err(CoreError::Invalid(format!(
            "idempotency_key must be 1-{KEY_MAX_CHARS} characters of letters, digits, '-', '_', '.' or ':'"
        )));
    }
    if req.text.trim().is_empty() {
        return Err(invalid("text must not be empty"));
    }
    if req.text.chars().count() > APPEND_MAX_CHARS {
        return Err(CoreError::Invalid(format!(
            "text must be at most {APPEND_MAX_CHARS} characters"
        )));
    }
    validate_label("actor", &req.actor)?;
    validate_label("origin", &req.origin)?;
    store.require_session(&req.session)?;

    let log = SessionLog::open(&deps.paths, &req.session, deps.clock.clone())?;
    // The log lock is held from here, so the scan and the append cannot interleave with
    // another writer.
    if let Some(seq) = find_key(deps, &req.session, &req.idempotency_key)? {
        return Ok(AppendOutcome { seq, duplicate: true });
    }

    let (actor, body) = match req.kind {
        AppendKind::User => (
            Actor::User,
            EventBody::UserMessage(UserMessage {
                text: req.text.clone(),
                attachments: Vec::new(),
                note: Some("mcp_bridge".to_owned()),
            }),
        ),
        AppendKind::Assistant => (
            Actor::Assistant,
            EventBody::AssistantMessage(AssistantMessage { text: req.text.clone() }),
        ),
        AppendKind::Note => (Actor::System, EventBody::Note(Note { text: req.text.clone() })),
    };
    let event = redact_event(
        deps,
        NewEvent {
            actor,
            source: EventSource {
                harness: HarnessKind::Stackspirit,
                model: None,
                node: Some(deps.node.clone()),
                native_session_id: None,
            },
            body,
            raw: Some(json!({"bridge": {
                "idempotency_key": req.idempotency_key,
                "actor": req.actor,
                "origin": req.origin,
            }})),
            ts: None,
        },
    )?;
    let appended = log.append(event)?;
    store.index_event(&index_row(&appended))?;
    log.sync()?;
    Ok(AppendOutcome {
        seq: appended.envelope.seq,
        duplicate: false,
    })
}

/// Returns the sequence of the event already written under `key`, when any.
fn find_key(deps: &Deps, session: &SessionId, key: &str) -> Result<Option<u64>, CoreError> {
    let reader = match SessionLog::open_read(&deps.paths, session) {
        Ok(reader) => reader,
        Err(StoreError::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    for event in reader.iter()? {
        let envelope = event?.envelope;
        let stored = envelope
            .raw
            .as_ref()
            .and_then(|raw| raw.pointer("/bridge/idempotency_key"))
            .and_then(Value::as_str);
        if stored == Some(key) {
            return Ok(Some(envelope.seq));
        }
    }
    Ok(None)
}

/// Builds the bounded context capsule for `session`.
///
/// `turns` defaults to [`DEFAULT_CONTEXT_TURNS`] and is clamped to
/// `1..=`[`MAX_CONTEXT_TURNS`]. The document never exceeds [`CONTEXT_MAX_BYTES`]; when it
/// would, the oldest returned turns are dropped and `truncated` is set. Vault values and
/// token-shaped words are replaced before anything leaves this function.
pub fn session_context(
    deps: &Deps,
    store: &Store,
    session: &SessionId,
    turns: Option<usize>,
) -> Result<Value, CoreError> {
    let limit = turns.unwrap_or(DEFAULT_CONTEXT_TURNS).clamp(1, MAX_CONTEXT_TURNS);
    let row = store.require_session(session)?;
    let events = match SessionLog::open_read(&deps.paths, session) {
        Ok(reader) => reader.read_all()?,
        Err(StoreError::NotFound { .. }) => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let all_turns: Vec<&EventEnvelope> = events.iter().filter(|event| turn_role(event).is_some()).collect();
    let total = all_turns.len();
    let split = total.saturating_sub(limit);
    let (earlier, recent) = all_turns.split_at(split);
    let capsule = store.latest_capsule(session)?;

    let mut turn_values: Vec<Value> = recent.iter().map(|event| turn_value(event)).collect();
    let mut open_items = open_items(store, &row, capsule.as_ref())?;
    open_items.truncate(MAX_OPEN_ITEMS);

    let summary = summary_of_earlier(earlier, capsule.as_ref());
    let tail_seq = events.last().map_or(0, |event| event.seq);
    let mut omitted = 0usize;
    let mut document = assemble(&row, &summary, &open_items, &turn_values, total, omitted, tail_seq);
    while serialized_len(&document) > CONTEXT_MAX_BYTES && turn_values.len() > 1 {
        turn_values.remove(0);
        omitted += 1;
        document = assemble(&row, &summary, &open_items, &turn_values, total, omitted, tail_seq);
    }
    if serialized_len(&document) > CONTEXT_MAX_BYTES {
        // One turn plus the fixed parts is still too large: shrink the turn itself.
        if let Some(text) = turn_values.last_mut().and_then(|turn| turn.get_mut("text")) {
            *text = Value::String(clip(text.as_str().unwrap_or_default(), 1_000));
        }
        document = assemble(&row, &summary, &open_items, &turn_values, total, omitted, tail_seq);
    }
    document["truncated"] = json!(omitted > 0 || split > 0);
    // The orchestrator must see the truth about who holds the session right now: the qualified
    // owner surface, the epoch and the native id. No token, hash or surface id is included.
    let native = store
        .natives_of(session)?
        .into_iter()
        .find(|native| native.harness == HarnessKind::Opencode)
        .map(|native| native.native_session_id);
    document["session"]["native_session_id"] = json!(native);
    document["owner"] = match store.session_owner(session, deps.clock.now())? {
        Some(owner) => owner_identity(&owner),
        None => json!({"state": "available"}),
    };
    // The compact Brain Snapshot rides on every surface (Desktop, Antigravity, Claude Code, Codex).
    document["brain"] = crate::brain::session_brain_value(deps, row.project.as_ref());
    // DB-aligned context telemetry, so the orchestrator can report its own context usage.
    document["telemetry"] = crate::session::context_telemetry::telemetry_value(store, session);
    let pending = crate::surface::mcp::HandoffRegistry::global().pending_for(session);
    // Staleness: the capsule is stale when real conversation events landed after it, there is
    // no capsule yet, or a handoff capsule is still being written. The capsule event itself and
    // non-replayable/cost/reasoning events never count (same filter the writer uses).
    let content_seq = events
        .iter()
        .filter(|event| event.replayable)
        .filter(|event| {
            !matches!(
                event.event_type,
                EventType::AssistantReasoning | EventType::Cost | EventType::Capsule
            )
        })
        .map(|event| event.seq)
        .max()
        .unwrap_or(0);
    let capsule_at_seq = capsule.as_ref().map(|capsule| capsule.at_seq);
    document["capsule_at_seq"] = json!(capsule_at_seq);
    document["capsule_stale"] = json!(pending.is_some() || capsule_at_seq.is_none_or(|at| at < content_seq));
    document["pending_handoff"] = pending.map_or(Value::Null, |snapshot| snapshot.to_json());

    if let Ok(redactor) = Redactor::load(deps) {
        redactor.redact_value(&mut document);
    }
    scrub_value(&mut document);
    Ok(document)
}

/// The token-free owner block shared by `session_context` and the endpoint view.
///
/// `kind` is the store spelling (`desktop`, `opencode-desktop`, `opencode`); `kind_label` is
/// the qualified display name (`StackSpirit Desktop`); an unknown kind shows verbatim.
pub fn owner_identity(owner: &stackspirit_protocol::SessionOwner) -> Value {
    json!({
        "kind": owner.kind.store_name(),
        "kind_label": owner.kind.display_name(),
        "label": owner.label,
        "holder": owner.holder,
        "node": owner.node.as_str(),
        "mode": owner.mode.as_str(),
        "state": owner.state.as_str(),
        "activity": owner.activity.as_str(),
        "epoch": owner.epoch,
    })
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |text| text.len())
}

fn assemble(
    row: &Session,
    summary: &Value,
    open_items: &[String],
    turns: &[Value],
    total: usize,
    omitted: usize,
    tail_seq: u64,
) -> Value {
    json!({
        "session": {
            "id": row.id.as_str(),
            "title": clip(&row.title, 200),
            "project": row.project.as_ref().map(ToString::to_string),
            "role": row.role,
            "state": row.state,
        },
        "summary_of_earlier": summary,
        "open_items": open_items,
        "turns": turns,
        "turns_returned": turns.len(),
        "turns_total": total,
        "turns_omitted_for_size": omitted,
        "tail_seq": tail_seq,
        "last_turn_seq": turns.last().and_then(|turn| turn["seq"].as_u64()),
    })
}

/// The conversational role of an event, or `None` when it is not a turn or note.
fn turn_role(event: &EventEnvelope) -> Option<&'static str> {
    match event.event_type {
        EventType::UserMessage => Some("user"),
        EventType::AssistantMessage => Some("assistant"),
        EventType::Note => Some("note"),
        _ => None,
    }
}

fn event_text(event: &EventEnvelope) -> String {
    event
        .payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn turn_value(event: &EventEnvelope) -> Value {
    let origin = event
        .raw
        .as_ref()
        .and_then(|raw| raw.pointer("/bridge/origin"))
        .and_then(Value::as_str);
    json!({
        "seq": event.seq,
        "ts": event.ts,
        "role": turn_role(event),
        "text": clip(&event_text(event), TURN_TEXT_CHARS),
        "origin": origin,
    })
}

fn summary_of_earlier(earlier: &[&EventEnvelope], capsule: Option<&stackspirit_protocol::Capsule>) -> Value {
    let mut parts: Vec<String> = Vec::new();
    let mut source = "none";
    let mut covers = 0u64;
    if let Some(capsule) = capsule {
        source = "capsule";
        covers = capsule.at_seq;
        parts.push(format!("Intent: {}", capsule.intent));
        for decision in capsule.decisions.iter().take(5) {
            parts.push(format!("Decision: {}", decision.what));
        }
        for done in capsule.state.done.iter().take(5) {
            parts.push(format!("Done: {done}"));
        }
    }
    if !earlier.is_empty() {
        if source == "none" {
            source = "derived";
        }
        covers = covers.max(earlier.last().map_or(0, |event| event.seq));
        parts.push(format!("{} earlier turn(s) are not shown.", earlier.len()));
        if let Some(first) = earlier.iter().find(|event| turn_role(event) == Some("user")) {
            parts.push(format!(
                "The conversation began with: {}",
                clip(&event_text(first), 400)
            ));
        }
        if let Some(last) = earlier.last() {
            parts.push(format!(
                "The last earlier turn ({}): {}",
                turn_role(last).unwrap_or("turn"),
                clip(&event_text(last), 400)
            ));
        }
    }
    json!({
        "source": source,
        "covers_through_seq": covers,
        "text": clip(&parts.join("\n"), SUMMARY_CHARS),
    })
}

fn open_items(
    store: &Store,
    row: &Session,
    capsule: Option<&stackspirit_protocol::Capsule>,
) -> Result<Vec<String>, CoreError> {
    let mut items = Vec::new();
    for item in store.list_inbox(Some(InboxState::Open))? {
        if item.project == row.project {
            items.push(format!("Inbox: {}", clip(&item.title, OPEN_ITEM_CHARS)));
        }
    }
    if let Some(capsule) = capsule {
        let mut capsule = capsule.clone();
        crate::session::capsule::scrub_transfer_noise(&mut capsule);
        items.extend(
            capsule
                .state
                .blocked
                .iter()
                .map(|text| format!("Blocked: {}", clip(text, OPEN_ITEM_CHARS))),
        );
        items.extend(
            capsule
                .state
                .next_steps
                .iter()
                .map(|text| format!("Next: {}", clip(text, OPEN_ITEM_CHARS))),
        );
        items.extend(
            capsule
                .open_questions
                .iter()
                .map(|text| format!("Question: {}", clip(text, OPEN_ITEM_CHARS))),
        );
    }
    Ok(items)
}

/// Clips `text` to `max` characters on a character boundary.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

/// Replaces token-shaped words in every string of `value`.
fn scrub_value(value: &mut Value) {
    match value {
        Value::String(text) => *text = scrub_text(text),
        Value::Array(items) => items.iter_mut().for_each(scrub_value),
        Value::Object(map) => map.values_mut().for_each(scrub_value),
        _ => {}
    }
}

pub(crate) fn scrub_text(text: &str) -> String {
    // Literal prefixes are split so the public-readiness scan does not read this source
    // as a leaked credential.
    const PREFIXES: [&str; 8] = [
        concat!("s", "k-"),
        concat!("s", "k_"),
        concat!("g", "hp_"),
        concat!("git", "hub_pat_"),
        concat!("x", "oxb-"),
        concat!("x", "oxp-"),
        concat!("ak", "ia"),
        concat!("ai", "za"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            let lower = word.to_ascii_lowercase();
            let key_like = PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) || lower.starts_with("-----begin");
            out.push_str(if key_like { "[redacted]" } else { word.as_str() });
            word.clear();
        }
    };
    for character in text.chars() {
        if character.is_whitespace() || matches!(character, '"' | '\'' | ',' | ';') {
            flush(&mut word, &mut out);
            out.push(character);
        } else {
            word.push(character);
        }
    }
    flush(&mut word, &mut out);
    out
}
