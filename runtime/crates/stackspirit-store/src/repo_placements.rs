//! Repository methods for orchestrator placement capabilities and move history.
//!
//! `orchestrator_placements` holds the current placement and capability flags of each
//! orchestrator; `orchestrator_placement_events` is an append-only log of every create and
//! explicit move. Both tables are additive (created idempotently on the first writable open),
//! so no schema version changes. No secrets are stored.

use rusqlite::{OptionalExtension, params};
use stackspirit_protocol::{
    NodeName, OrchestratorCapabilities, OrchestratorLocation, OrchestratorPlacementEvent, PlacementEventKind,
};

use crate::convert::{corrupt, ts_from_text, ts_to_text};
use crate::db::Store;
use crate::error::StoreError;

fn location_text(location: OrchestratorLocation) -> &'static str {
    match location {
        OrchestratorLocation::Home => "home",
        OrchestratorLocation::Node => "node",
    }
}

fn parse_location(text: &str, what: &str) -> Result<OrchestratorLocation, StoreError> {
    match text {
        "home" => Ok(OrchestratorLocation::Home),
        "node" => Ok(OrchestratorLocation::Node),
        other => Err(corrupt(what, other)),
    }
}

fn parse_node(text: Option<String>, what: &str) -> Result<Option<NodeName>, StoreError> {
    text.map(|value| NodeName::parse(&value).map_err(|err| corrupt(what, err)))
        .transpose()
}

fn kind_text(kind: PlacementEventKind) -> &'static str {
    match kind {
        PlacementEventKind::Create => "create",
        PlacementEventKind::Move => "move",
    }
}

impl Store {
    /// Records one placement event and makes `capabilities` the current record, atomically.
    pub fn record_orchestrator_placement(
        &self,
        event: &OrchestratorPlacementEvent,
        capabilities: &OrchestratorCapabilities,
    ) -> Result<i64, StoreError> {
        self.transaction(|store| {
            store.conn.execute(
                "INSERT INTO main.orchestrator_placement_events (
                   name, kind, from_location, from_node, to_location, to_node, keep_running, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    event.name,
                    kind_text(event.kind),
                    event.from_location.map(location_text),
                    event.from_node.as_ref().map(|node| node.as_str().to_owned()),
                    location_text(event.to_location),
                    event.to_node.as_ref().map(|node| node.as_str().to_owned()),
                    i64::from(event.keep_running),
                    ts_to_text(event.at),
                ],
            )?;
            let id = store.conn.last_insert_rowid();
            let labels = serde_json::to_string(&capabilities.labels).map_err(|err| corrupt("labels", err))?;
            store.conn.execute(
                "INSERT INTO main.orchestrator_placements (
                   name, location, node, has_local_logins, has_local_files, has_local_tools,
                   keeps_running_on_home, labels_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(name) DO UPDATE SET
                   location = excluded.location,
                   node = excluded.node,
                   has_local_logins = excluded.has_local_logins,
                   has_local_files = excluded.has_local_files,
                   has_local_tools = excluded.has_local_tools,
                   keeps_running_on_home = excluded.keeps_running_on_home,
                   labels_json = excluded.labels_json,
                   updated_at = excluded.updated_at",
                params![
                    event.name,
                    location_text(capabilities.location),
                    capabilities.node.as_ref().map(|node| node.as_str().to_owned()),
                    i64::from(capabilities.has_local_logins),
                    i64::from(capabilities.has_local_files),
                    i64::from(capabilities.has_local_tools),
                    i64::from(capabilities.keeps_running_on_home),
                    labels,
                    ts_to_text(event.at),
                ],
            )?;
            Ok(id)
        })
    }

    /// Returns the persisted capabilities of an orchestrator, when a placement was recorded.
    pub fn orchestrator_capabilities(&self, name: &str) -> Result<Option<OrchestratorCapabilities>, StoreError> {
        type Raw = (String, Option<String>, i64, i64, i64, i64, String);
        let raw: Option<Raw> = self
            .conn
            .query_row(
                "SELECT location, node, has_local_logins, has_local_files, has_local_tools,
                        keeps_running_on_home, labels_json
                 FROM main.orchestrator_placements WHERE name = ?1",
                [name],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        Ok(Some(OrchestratorCapabilities {
            location: parse_location(&raw.0, "orchestrator_placements.location")?,
            node: parse_node(raw.1, "orchestrator_placements.node")?,
            has_local_logins: raw.2 != 0,
            has_local_files: raw.3 != 0,
            has_local_tools: raw.4 != 0,
            keeps_running_on_home: raw.5 != 0,
            labels: serde_json::from_str(&raw.6).map_err(|err| corrupt("orchestrator_placements.labels_json", err))?,
        }))
    }

    /// Lists the placement events of one orchestrator, oldest first.
    pub fn orchestrator_placement_history(&self, name: &str) -> Result<Vec<OrchestratorPlacementEvent>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, name, kind, from_location, from_node, to_location, to_node, keep_running, at
             FROM main.orchestrator_placement_events WHERE name = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map([name], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let raw = row?;
            out.push(OrchestratorPlacementEvent {
                id: raw.0,
                name: raw.1,
                kind: match raw.2.as_str() {
                    "create" => PlacementEventKind::Create,
                    "move" => PlacementEventKind::Move,
                    other => return Err(corrupt("orchestrator_placement_events.kind", other)),
                },
                from_location: raw
                    .3
                    .as_deref()
                    .map(|text| parse_location(text, "orchestrator_placement_events.from_location"))
                    .transpose()?,
                from_node: parse_node(raw.4, "orchestrator_placement_events.from_node")?,
                to_location: parse_location(&raw.5, "orchestrator_placement_events.to_location")?,
                to_node: parse_node(raw.6, "orchestrator_placement_events.to_node")?,
                keep_running: raw.7 != 0,
                at: ts_from_text(&raw.8, "orchestrator_placement_events.at")?,
            });
        }
        Ok(out)
    }
}
