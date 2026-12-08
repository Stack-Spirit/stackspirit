//! DB-aligned context telemetry of one Universal Session.
//!
//! One lightweight JSON record per session lives in the global store's `kv` table under
//! `session_telemetry:<session_id>`, so no schema migration is needed. Surfaces push their live
//! context reading (`stackspirit session telemetry`), `session compact` resets it to the
//! compacted capsule's size estimate, and `session_context` returns it so an orchestrator can
//! report its own context usage. The record holds numbers and a surface id only, never text.

use serde::{Deserialize, Serialize};
use stackspirit_protocol::{SessionId, Timestamp};
use stackspirit_store::Store;

use crate::error::CoreError;

/// The `kv` key prefix.
pub const TELEMETRY_KEY_PREFIX: &str = "session_telemetry:";

/// Approximate bytes per token used to estimate a compacted capsule's size.
pub const BYTES_PER_TOKEN: u64 = 4;

/// The stored record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionTelemetry {
    /// Tokens currently in the context window.
    #[serde(default)]
    pub context_used: Option<u64>,
    /// The model's context window.
    #[serde(default)]
    pub context_limit: Option<u64>,
    /// Context fill in percent (one decimal, capped at 100).
    #[serde(default)]
    pub usage_percent: Option<f64>,
    /// Prompt-cache hit share in percent.
    #[serde(default)]
    pub cache_hit_percent: Option<f64>,
    /// Cumulative cost in USD.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// The surface that reported the reading.
    #[serde(default)]
    pub surface_id: Option<String>,
    /// When the record was last written.
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// A partial update; `None` keeps the stored value.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetryUpdate {
    /// New context tokens used.
    pub context_used: Option<u64>,
    /// New context window.
    pub context_limit: Option<u64>,
    /// New cache hit percent.
    pub cache_hit_percent: Option<f64>,
    /// New cost in USD.
    pub cost_usd: Option<f64>,
    /// Reporting surface id.
    pub surface_id: Option<String>,
}

fn key(session: &SessionId) -> String {
    format!("{TELEMETRY_KEY_PREFIX}{session}")
}

fn percent(used: Option<u64>, limit: Option<u64>) -> Option<f64> {
    let (used, limit) = (used?, limit.filter(|limit| *limit > 0)?);
    let value = (used as f64 / limit as f64 * 100.0).min(100.0);
    Some((value * 10.0).round() / 10.0)
}

/// Reads the stored record, if any. A corrupt value reads as absent.
pub fn read_telemetry(store: &Store, session: &SessionId) -> Result<Option<SessionTelemetry>, CoreError> {
    Ok(store
        .kv_get(&key(session))?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

/// Merges `update` into the stored record, recomputes `usage_percent` and stamps `updated_at`.
pub fn write_telemetry(
    store: &Store,
    session: &SessionId,
    update: &TelemetryUpdate,
    now: Timestamp,
) -> Result<SessionTelemetry, CoreError> {
    let mut record = read_telemetry(store, session)?.unwrap_or_default();
    if update.context_used.is_some() {
        record.context_used = update.context_used;
    }
    if update.context_limit.is_some() {
        record.context_limit = update.context_limit.filter(|limit| *limit > 0);
    }
    if update.cache_hit_percent.is_some() {
        record.cache_hit_percent = update.cache_hit_percent;
    }
    if update.cost_usd.is_some() {
        record.cost_usd = update.cost_usd;
    }
    if update.surface_id.is_some() {
        record.surface_id.clone_from(&update.surface_id);
    }
    record.usage_percent = percent(record.context_used, record.context_limit);
    record.updated_at = Some(now.to_string());
    let text = serde_json::to_string(&record).map_err(|err| CoreError::Invalid(err.to_string()))?;
    store.kv_set(&key(session), &text)?;
    Ok(record)
}

/// Estimated context tokens of a compacted capsule serialised to `capsule_bytes`.
#[must_use]
pub fn estimate_context_tokens(capsule_bytes: usize) -> u64 {
    capsule_bytes as u64 / BYTES_PER_TOKEN
}

/// Resets the stored context reading after a compaction to the capsule's size estimate. Keeps
/// the limit, cache and cost readings.
pub fn record_compaction(
    store: &Store,
    session: &SessionId,
    capsule_bytes: usize,
    now: Timestamp,
) -> Result<SessionTelemetry, CoreError> {
    write_telemetry(
        store,
        session,
        &TelemetryUpdate {
            context_used: Some(estimate_context_tokens(capsule_bytes)),
            ..TelemetryUpdate::default()
        },
        now,
    )
}

/// The `telemetry` value `session_context` returns: the record, or `null` when none exists.
#[must_use]
pub fn telemetry_value(store: &Store, session: &SessionId) -> serde_json::Value {
    match read_telemetry(store, session) {
        Ok(Some(record)) => serde_json::to_value(record).unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid() -> SessionId {
        SessionId::new()
    }

    fn now() -> Timestamp {
        Timestamp::parse("2026-12-06T12:00:00Z").expect("ts")
    }

    #[test]
    fn round_trip_computes_percent_and_merges() {
        let store = Store::open_memory().expect("store");
        let session = sid();
        assert!(read_telemetry(&store, &session).expect("read").is_none());
        assert!(telemetry_value(&store, &session).is_null());
        write_telemetry(
            &store,
            &session,
            &TelemetryUpdate {
                context_used: Some(12_400),
                context_limit: Some(1_048_576),
                cache_hit_percent: Some(98.5),
                cost_usd: Some(0.08),
                surface_id: Some("surf-1".to_owned()),
            },
            now(),
        )
        .expect("write");
        // A later partial update keeps the other fields.
        write_telemetry(
            &store,
            &session,
            &TelemetryUpdate {
                context_used: Some(20_000),
                ..TelemetryUpdate::default()
            },
            now(),
        )
        .expect("update");
        let value = telemetry_value(&store, &session);
        assert_eq!(value["context_used"], 20_000);
        assert_eq!(value["context_limit"], 1_048_576);
        assert_eq!(value["usage_percent"], 1.9);
        assert_eq!(value["cache_hit_percent"], 98.5);
        assert_eq!(value["surface_id"], "surf-1");
        assert!(value["updated_at"].is_string());
    }

    #[test]
    fn compaction_resets_context_to_capsule_estimate() {
        let store = Store::open_memory().expect("store");
        let session = sid();
        write_telemetry(
            &store,
            &session,
            &TelemetryUpdate {
                context_used: Some(874_306),
                context_limit: Some(1_048_576),
                ..TelemetryUpdate::default()
            },
            now(),
        )
        .expect("write");
        let record = record_compaction(&store, &session, 8_000, now()).expect("compact");
        assert_eq!(record.context_used, Some(2_000));
        assert_eq!(record.context_limit, Some(1_048_576));
        assert_eq!(record.usage_percent, Some(0.2));
    }
}
