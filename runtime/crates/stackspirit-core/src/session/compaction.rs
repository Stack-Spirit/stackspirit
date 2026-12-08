//! Universal Session rolling compaction (`stackspirit session compact`, MCP `session_compact`).
//!
//! Hermes-style semantics: the protected head of the session (its intent) and the most recent
//! `keep_turns` turns stay verbatim; every older turn is folded into **one cumulative rolling
//! capsule** (`trigger: "compact"`). A later compaction starts from the previous compact capsule
//! and supersedes it, so summaries never stack. The raw `log.jsonl` is never touched: history
//! stays on disk and `sessions.compacted_at` / `sessions.last_capsule_id` only record that a
//! rolling summary exists, so `session_context` and `session_resume` return the summary plus
//! the recent tail on every surface.
//!
//! The folding is deterministic (no model call). Before the capsule is written, a
//! [`PreCompactEvent`] with the secret-redacted turns being folded is offered to a
//! [`PreCompactHook`]; Phase 3's Brain plugs Hindsight `Retain` in there without rewriting
//! compaction.

use serde::Serialize;
use stackspirit_protocol::{
    CAPSULE_VERSION, Capsule, CapsuleId, CapsuleState, CapsuleTrigger, EventEnvelope, EventType, Executor, ExecutorRef,
    HarnessKind, SessionId, Timestamp,
};
use stackspirit_store::session_log::SessionLog;
use stackspirit_store::{Store, StoreError};

use crate::deps::Deps;
use crate::error::CoreError;
use crate::session::bridge::scrub_text;
use crate::session::service::{persist_capsule, telemetry};
use crate::vault::redact_text;

/// Recent turns kept verbatim when the caller does not choose.
pub const DEFAULT_KEEP_TURNS: usize = 12;

/// The most recent turns a caller may ask to keep.
pub const MAX_KEEP_TURNS: usize = 1_000;

/// Characters of one folded turn kept in the capsule digest.
const DIGEST_CHARS: usize = 240;

/// Characters of one folded turn handed to the `PreCompact` hook.
const HOOK_TURN_CHARS: usize = 4_000;

/// Digest lines kept in the rolling capsule; older lines are elided into a counter.
const MAX_DIGEST_LINES: usize = 200;

/// Prefix of the elision marker kept as the first `done` entry.
const ELIDED_PREFIX: &str = "[elided ";

/// One turn that is about to be folded, already secret-redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoldedTurn {
    /// Session event sequence.
    pub seq: u64,
    /// `user`, `assistant` or `note`.
    pub role: String,
    /// Redacted text, clipped to a bounded length.
    pub text: String,
}

/// The `PreCompact` payload: everything Phase 3 needs to retain what is about to be folded.
///
/// The payload never contains a secret value: turn text passes the vault redactor and the
/// token-shape scrubber before it is built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PreCompactEvent {
    /// Session being compacted.
    pub session: SessionId,
    /// Turns being folded now, oldest first.
    pub turns: Vec<FoldedTurn>,
    /// Recent turns that stay verbatim.
    pub keep_turns: usize,
    /// First and last event sequence of the folded turns.
    pub folded_from_seq: u64,
    /// Last folded event sequence (the new capsule's `at_seq`).
    pub folded_through_seq: u64,
    /// Rolling capsule this compaction supersedes, when any.
    pub previous_capsule: Option<CapsuleId>,
}

/// A seam called with the [`PreCompactEvent`] before the rolling capsule is written.
///
/// An error aborts the compaction, so a retain failure never loses unretained turns (the
/// raw log is preserved either way).
pub trait PreCompactHook: Send + Sync {
    /// Observes the turns about to be folded.
    fn pre_compact(&self, event: &PreCompactEvent) -> Result<(), CoreError>;
}

/// What one `session compact` did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompactOutcome {
    /// Session compacted.
    pub session: SessionId,
    /// True when no older turn needed folding and nothing was written.
    pub noop: bool,
    /// Rolling capsule now carrying the folded history (the existing one on a no-op).
    pub capsule_id: Option<CapsuleId>,
    /// Compact capsule this one superseded.
    pub superseded_capsule_id: Option<CapsuleId>,
    /// Turns folded by this call.
    pub folded_turns: usize,
    /// Turns the rolling capsule covers in total.
    pub total_folded_turns: usize,
    /// Recent turns left verbatim.
    pub kept_turns: usize,
    /// Last event sequence the capsule covers.
    pub folded_through_seq: Option<u64>,
    /// `sessions.compacted_at` after the call.
    pub compacted_at: Option<Timestamp>,
}

/// Clamps a caller-provided `keep_turns` into `0..=MAX_KEEP_TURNS`, defaulting to 12.
pub fn resolve_keep_turns(keep: Option<usize>) -> Result<usize, CoreError> {
    match keep {
        None => Ok(DEFAULT_KEEP_TURNS),
        Some(value) if value <= MAX_KEEP_TURNS => Ok(value),
        Some(_) => Err(CoreError::Invalid(format!(
            "keep_turns must be at most {MAX_KEEP_TURNS}"
        ))),
    }
}

/// Folds the turns older than the last `keep_turns` into one cumulative rolling capsule.
///
/// The caller must already have verified the lease (CLI) or surface scope (MCP). The raw log
/// is never modified except for the normal `capsule` event that records the new capsule.
pub fn compact_session_rolling(
    deps: &Deps,
    store: &Store,
    session: &SessionId,
    keep_turns: usize,
    hook: Option<&dyn PreCompactHook>,
) -> Result<CompactOutcome, CoreError> {
    let row = store.require_session(session)?;
    let events = match SessionLog::open_read(&deps.paths, session) {
        Ok(reader) => reader.read_all()?,
        Err(StoreError::NotFound { .. }) => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let previous = store
        .list_capsules(session)?
        .into_iter()
        .find(|capsule| capsule.trigger == CapsuleTrigger::Compact);
    let already_through = previous.as_ref().map_or(0, |capsule| capsule.at_seq);

    let turns: Vec<&EventEnvelope> = events.iter().filter(|event| turn_role(event).is_some()).collect();
    let split = turns.len().saturating_sub(keep_turns);
    let head = &turns[..split];
    let kept = turns.len() - split;
    let total_folded = head.len();
    let fresh: Vec<&EventEnvelope> = head
        .iter()
        .copied()
        .filter(|event| event.seq > already_through)
        .collect();

    if fresh.is_empty() {
        return Ok(CompactOutcome {
            session: session.clone(),
            noop: true,
            capsule_id: previous.as_ref().map(|capsule| capsule.capsule_id.clone()),
            superseded_capsule_id: None,
            folded_turns: 0,
            total_folded_turns: total_folded,
            kept_turns: kept,
            folded_through_seq: previous.as_ref().map(|capsule| capsule.at_seq),
            compacted_at: store.lifecycle_compacted_at(session)?,
        });
    }

    let folded: Vec<FoldedTurn> = fresh
        .iter()
        .map(|event| FoldedTurn {
            seq: event.seq,
            role: turn_role(event).unwrap_or("turn").to_owned(),
            text: sanitize(deps, &clip(&event_text(event), HOOK_TURN_CHARS)),
        })
        .collect();
    let through = fresh.last().map_or(1, |event| event.seq).max(1);
    let from_seq = fresh.first().map_or(1, |event| event.seq);

    if let Some(hook) = hook {
        hook.pre_compact(&PreCompactEvent {
            session: session.clone(),
            turns: folded.clone(),
            keep_turns,
            folded_from_seq: from_seq,
            folded_through_seq: through,
            previous_capsule: previous.as_ref().map(|capsule| capsule.capsule_id.clone()),
        })?;
    }

    let now = deps.clock.now();
    let intent = match &previous {
        Some(capsule) => capsule.intent.clone(),
        None => {
            let title = sanitize(deps, row.title.trim());
            if title.is_empty() {
                let first = head
                    .iter()
                    .find(|event| turn_role(event) == Some("user"))
                    .map(|event| sanitize(deps, &clip(&event_text(event), 400)))
                    .filter(|text| !text.trim().is_empty());
                first.unwrap_or_else(|| format!("Session {session}"))
            } else {
                title
            }
        }
    };

    // Cumulative digest: the previous rolling capsule's lines, then the newly folded turns.
    let mut digest: Vec<String> = previous
        .as_ref()
        .map(|capsule| {
            capsule
                .state
                .done
                .iter()
                .filter(|line| !line.starts_with(ELIDED_PREFIX))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut elided = previous
        .as_ref()
        .and_then(|capsule| capsule.state.done.first())
        .and_then(|line| parse_elided(line))
        .unwrap_or(0);
    digest.extend(
        folded
            .iter()
            .filter(|turn| !turn.text.trim().is_empty())
            .map(|turn| format!("#{} {}: {}", turn.seq, turn.role, clip(turn.text.trim(), DIGEST_CHARS))),
    );
    if digest.len() > MAX_DIGEST_LINES {
        let drop = digest.len() - MAX_DIGEST_LINES;
        digest.drain(..drop);
        elided += drop;
    }
    let mut done = Vec::with_capacity(digest.len() + 1);
    if elided > 0 {
        done.push(format!(
            "{ELIDED_PREFIX}{elided} older folded turn(s); see the preserved raw log]"
        ));
    }
    done.extend(digest);

    let mut gotchas: Vec<String> = previous
        .as_ref()
        .map(|capsule| {
            capsule
                .gotchas
                .iter()
                .filter(|line| !line.starts_with("Rolling compaction:"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    gotchas.insert(
        0,
        format!(
            "Rolling compaction: {total_folded} turn(s) folded through event seq {through}; the last {kept} turn(s) \
             follow verbatim and the raw log.jsonl is preserved."
        ),
    );

    let from = ExecutorRef {
        executor: row.executor.clone().unwrap_or_else(|| Executor {
            harness: HarnessKind::Stackspirit,
            model: "compact".to_owned(),
            effort: None,
            variant: None,
        }),
        node: Some(row.node.clone()),
    };
    let capsule = Capsule {
        version: CAPSULE_VERSION,
        capsule_id: CapsuleId::new(),
        session_id: session.clone(),
        created_at: now,
        at_seq: through,
        trigger: CapsuleTrigger::Compact,
        from,
        intent,
        constraints: previous.as_ref().map(|c| c.constraints.clone()).unwrap_or_default(),
        decisions: previous.as_ref().map(|c| c.decisions.clone()).unwrap_or_default(),
        state: CapsuleState {
            done,
            in_progress: previous
                .as_ref()
                .map(|c| c.state.in_progress.clone())
                .unwrap_or_default(),
            blocked: previous.as_ref().map(|c| c.state.blocked.clone()).unwrap_or_default(),
            next_steps: previous
                .as_ref()
                .map(|c| c.state.next_steps.clone())
                .unwrap_or_default(),
        },
        files: previous.as_ref().map(|c| c.files.clone()).unwrap_or_default(),
        gotchas,
        open_questions: previous.as_ref().map(|c| c.open_questions.clone()).unwrap_or_default(),
        telemetry: telemetry(&events),
    };
    capsule.validate()?;
    let capsule = sanitize_capsule(deps, capsule)?;
    persist_capsule(deps, store, &capsule)?;
    store.set_session_compacted(session, now)?;
    // Best effort: the live context is now about the capsule's size until an engine reports.
    let capsule_bytes = serde_json::to_vec(&capsule).map_or(0, |bytes| bytes.len());
    let _ = crate::session::context_telemetry::record_compaction(store, session, capsule_bytes, now);

    Ok(CompactOutcome {
        session: session.clone(),
        noop: false,
        capsule_id: Some(capsule.capsule_id),
        superseded_capsule_id: previous.map(|capsule| capsule.capsule_id),
        folded_turns: folded.len(),
        total_folded_turns: total_folded,
        kept_turns: kept,
        folded_through_seq: Some(through),
        compacted_at: Some(now),
    })
}

/// Parses the count out of an elision marker line.
fn parse_elided(line: &str) -> Option<usize> {
    line.strip_prefix(ELIDED_PREFIX)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Redacts vault values and token-shaped words from `text`.
fn sanitize(deps: &Deps, text: &str) -> String {
    scrub_text(&redact_text(deps, text))
}

/// Redacts every string of the capsule through the vault and the token scrubber.
fn sanitize_capsule(deps: &Deps, capsule: Capsule) -> Result<Capsule, CoreError> {
    let mut value = serde_json::to_value(&capsule).map_err(|error| CoreError::Invalid(error.to_string()))?;
    scrub_strings(deps, &mut value);
    serde_json::from_value(value).map_err(|error| CoreError::Invalid(error.to_string()))
}

fn scrub_strings(deps: &Deps, value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => *text = sanitize(deps, text),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|item| scrub_strings(deps, item)),
        serde_json::Value::Object(map) => map.values_mut().for_each(|item| scrub_strings(deps, item)),
        _ => {}
    }
}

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
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}
