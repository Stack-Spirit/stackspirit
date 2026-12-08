//! Persisted lease activity (ss-272): the additive migration, the stored value and its reads.

use stackspirit_protocol::{
    Lease, NodeName, OwnershipState, SessionId, SurfaceActivity, SurfaceId, SurfaceKind, Timestamp,
};
use stackspirit_store::{NodePaths, Store};
use tempfile::tempdir;

const NOW: &str = "2026-12-01T10:00:00Z";
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const SURFACE: &str = "01HZZZZZZZZZZZZZZZZZZZZZ03";

fn ts(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("timestamp")
}

/// Rewrites `leases` the way a pre-ss-272 home has it: no `activity` / `activity_at` column.
fn strip_activity(paths: &NodePaths) {
    let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let sql: String = conn
        .query_row("SELECT sql FROM sqlite_master WHERE name = 'leases'", [], |r| r.get(0))
        .unwrap();
    let start = sql.find("  activity     TEXT").expect("activity column in DDL");
    let end = sql.find("  CHECK (owner_mode").expect("table check");
    let old = format!("{}{}", &sql[..start], &sql[end..]).replacen("CREATE TABLE leases", "CREATE TABLE leases_old", 1);
    conn.execute_batch(&format!(
        "{old}; DROP TABLE leases; ALTER TABLE leases_old RENAME TO leases;"
    ))
    .unwrap();
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('leases') WHERE name LIKE 'activity%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(columns, 0, "the old shape has no activity columns");
}

#[test]
fn migration_adds_the_activity_columns_with_idle_defaults_and_old_rows_still_read() {
    let tmp = tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path().join("old"));
    paths.ensure().expect("paths");
    drop(Store::open(&paths).expect("store"));
    strip_activity(&paths);
    {
        let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute(
            "INSERT INTO leases (session_id, surface_id, surface_kind, node, holder, token_hash, acquired_at, heartbeat_at)
             VALUES (?1, ?2, 'desktop', 'macbook', 'stackspirit', ?3, ?4, ?4)",
            rusqlite::params![SESSION, SURFACE, HASH, NOW],
        )
        .unwrap();
    }

    let store = Store::open(&paths).expect("reopen migrates");
    let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
    let (activity, activity_at): (String, Option<String>) = conn
        .query_row(
            "SELECT activity, activity_at FROM leases WHERE session_id = ?1",
            [SESSION],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("old row has the new columns");
    assert_eq!(activity, "idle", "old rows default to idle");
    assert_eq!(activity_at, None);
    let bad = conn.execute("UPDATE leases SET activity = 'running'", []);
    assert!(bad.is_err(), "the CHECK keeps the three stored words");

    let lease = store.lease(&SessionId::parse(SESSION).unwrap()).unwrap();
    assert!(lease.is_some(), "the old row still reads");
    drop(store);
    let again = Store::open(&paths).expect("idempotent reopen");
    assert!(again.lease(&SessionId::parse(SESSION).unwrap()).unwrap().is_some());
}

fn seed_session(paths: &NodePaths) -> (Store, SessionId) {
    let store = Store::open(paths).expect("store");
    let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sessions')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(columns.iter().any(|c| c == "id"));
    conn.execute(
        "INSERT INTO sessions (id, node, cwd, state, created_at, updated_at)
         VALUES (?1, 'macbook', '/tmp', 'idle', ?2, ?2)",
        rusqlite::params![SESSION, NOW],
    )
    .unwrap();
    drop(conn);
    (store, SessionId::parse(SESSION).unwrap())
}

#[test]
fn a_stored_activity_is_reported_and_a_takeover_resets_it() {
    let tmp = tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path().join("home"));
    paths.ensure().expect("paths");
    let (store, session) = seed_session(&paths);
    let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    conn.execute(
        "INSERT INTO leases (session_id, surface_id, surface_kind, node, holder, token_hash, acquired_at, heartbeat_at)
         VALUES (?1, ?2, 'desktop', 'macbook', 'stackspirit', ?3, ?4, ?4)",
        rusqlite::params![SESSION, SURFACE, HASH, NOW],
    )
    .unwrap();
    let surface = SurfaceId(SURFACE.to_owned());
    let node = NodeName::parse("macbook").unwrap();
    let now = ts(NOW);

    let owner = store.session_owner(&session, now).unwrap().expect("owner");
    assert_eq!(owner.activity, SurfaceActivity::Idle);

    for activity in [
        SurfaceActivity::Working,
        SurfaceActivity::Waiting,
        SurfaceActivity::Idle,
    ] {
        assert!(
            store
                .set_surface_lease_activity(&session, &surface, &node, activity, now)
                .unwrap()
        );
        let stored: String = conn
            .query_row("SELECT activity FROM leases WHERE session_id = ?1", [SESSION], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stored, activity.as_str());
        assert_eq!(store.session_owner(&session, now).unwrap().unwrap().activity, activity);
    }

    // Activity is separate from state: a stale owner keeps its stored activity.
    store
        .set_surface_lease_activity(&session, &surface, &node, SurfaceActivity::Working, now)
        .unwrap();
    let later = ts("2026-12-01T10:05:00Z");
    let stale = store.session_owner(&session, later).unwrap().unwrap();
    assert_eq!(stale.state, OwnershipState::Stale);
    assert_eq!(stale.activity, SurfaceActivity::Working);

    // Another surface's takeover replaces the owner with a new epoch and a fresh activity.
    let takeover = Lease {
        session_id: session.clone(),
        surface_id: Some(SurfaceId("01HZZZZZZZZZZZZZZZZZZZZZ04".to_owned())),
        surface_kind: SurfaceKind::Opencode,
        node,
        holder: "mac".to_owned(),
        token: "t".repeat(52),
        acquired_at: later,
        heartbeat_at: later,
    };
    conn.execute(
        "INSERT INTO surfaces (id, kind, node, holder, created_at, last_seen_at)
         VALUES ('01HZZZZZZZZZZZZZZZZZZZZZ04', 'opencode', 'macbook', 'mac', ?1, ?1)",
        [NOW],
    )
    .unwrap();
    let before = store.ownership(&session).unwrap().unwrap().epoch;
    store.take_lease(&takeover).expect("takeover of a stale owner");
    let after = store.session_owner(&session, later).unwrap().unwrap();
    assert_eq!(after.epoch, before + 1);
    assert_eq!(after.activity, SurfaceActivity::Idle);
    assert_eq!(after.state, OwnershipState::Active);
}
