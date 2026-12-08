//! Orchestrator placement capabilities and durable move history, including additive creation.

use rusqlite::Connection;
use stackspirit_protocol::{
    NodeName, OrchestratorCapabilities, OrchestratorLocation, OrchestratorPlacementEvent, PlacementEventKind, Timestamp,
};
use stackspirit_store::{NodePaths, Store};

fn node(name: &str) -> NodeName {
    NodeName::parse(name).expect("node")
}

fn event(
    kind: PlacementEventKind,
    from: Option<(OrchestratorLocation, Option<NodeName>)>,
    to: (OrchestratorLocation, Option<NodeName>),
    keep_running: bool,
    at: &str,
) -> OrchestratorPlacementEvent {
    OrchestratorPlacementEvent {
        id: 0,
        name: "main".to_owned(),
        kind,
        from_location: from.as_ref().map(|value| value.0),
        from_node: from.and_then(|value| value.1),
        to_location: to.0,
        to_node: to.1,
        keep_running,
        at: Timestamp::parse(at).expect("timestamp"),
    }
}

#[test]
fn records_current_capabilities_and_every_move() {
    let store = Store::open_memory().expect("store");
    assert!(store.orchestrator_capabilities("main").unwrap().is_none());

    let mac = (OrchestratorLocation::Node, Some(node("mac")));
    let home = (OrchestratorLocation::Home, None);
    let on_mac = OrchestratorCapabilities::for_placement(mac.0, mac.1.clone());
    let on_home = OrchestratorCapabilities::for_placement(home.0, None);

    store
        .record_orchestrator_placement(
            &event(
                PlacementEventKind::Create,
                None,
                mac.clone(),
                false,
                "2026-03-01T00:00:00.000Z",
            ),
            &on_mac,
        )
        .expect("create");
    assert_eq!(store.orchestrator_capabilities("main").unwrap(), Some(on_mac.clone()));
    assert!(on_mac.has_local_logins && !on_mac.keeps_running_on_home);

    store
        .record_orchestrator_placement(
            &event(
                PlacementEventKind::Move,
                Some(mac.clone()),
                home.clone(),
                true,
                "2026-03-02T00:00:00.000Z",
            ),
            &on_home,
        )
        .expect("move home");
    assert_eq!(store.orchestrator_capabilities("main").unwrap(), Some(on_home.clone()));
    assert!(!on_home.has_local_logins && on_home.keeps_running_on_home);

    let history = store.orchestrator_placement_history("main").expect("history");
    assert_eq!(history.len(), 2);
    assert!(history[0].id < history[1].id);
    assert_eq!(history[0].kind, PlacementEventKind::Create);
    assert_eq!(history[0].from_location, None);
    assert_eq!(history[1].from_node, Some(node("mac")));
    assert_eq!(history[1].to_location, OrchestratorLocation::Home);
    assert!(history[1].keep_running);
    assert!(store.orchestrator_placement_history("other").unwrap().is_empty());
}

#[test]
fn an_existing_home_without_the_tables_gains_them_on_open() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path());
    drop(Store::open(&paths).expect("create home"));
    {
        let conn = Connection::open(paths.db_path()).expect("raw open");
        conn.execute_batch("DROP TABLE orchestrator_placements; DROP TABLE orchestrator_placement_events;")
            .expect("drop");
    }
    let store = Store::open(&paths).expect("reopen adds the tables");
    assert_eq!(store.global_schema_version().unwrap(), 8, "no version bump");
    assert!(store.orchestrator_capabilities("main").unwrap().is_none());
    assert!(store.orchestrator_placement_history("main").unwrap().is_empty());
}
