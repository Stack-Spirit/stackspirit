//! Releasing a desktop surface prunes its row unless a lease or a pairing still references it.

use stackspirit_protocol::SurfaceId;
use stackspirit_store::{NodePaths, Store};
use tempfile::tempdir;

const NOW: &str = "2026-12-01T10:00:00Z";
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn add_surface(conn: &rusqlite::Connection, id: &str, kind: &str) {
    conn.execute(
        "INSERT INTO surfaces (id, kind, node, holder, created_at, last_seen_at, label)
         VALUES (?1, ?2, 'macbook', 'mac', ?3, ?3, 'StackSpirit Desktop · macbook')",
        rusqlite::params![id, kind, NOW],
    )
    .unwrap();
}

#[test]
fn releasing_deletes_an_unreferenced_desktop_row_and_keeps_referenced_ones() {
    let tmp = tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path().join("home"));
    paths.ensure().expect("paths");
    let store = Store::open(&paths).expect("store");
    let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();

    let loose = "01HZZZZZZZZZZZZZZZZZZZZZ01";
    let paired = "01HZZZZZZZZZZZZZZZZZZZZZ02";
    let leased = "01HZZZZZZZZZZZZZZZZZZZZZ03";
    let other_kind = "01HZZZZZZZZZZZZZZZZZZZZZ04";
    add_surface(&conn, loose, "desktop");
    add_surface(&conn, paired, "desktop");
    add_surface(&conn, leased, "desktop");
    add_surface(&conn, other_kind, "opencode");
    conn.execute(
        "INSERT INTO surface_tokens (id, surface_id, token_hash, prefix, scopes_json, created_at)
         VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FB0', ?1, ?2, 'stackspirit_surf_abc', '[]', ?3)",
        rusqlite::params![paired, HASH, NOW],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO leases (session_id, surface_id, surface_kind, node, holder, token_hash, acquired_at, heartbeat_at)
         VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', ?1, 'desktop', 'macbook', 'mac', ?2, ?3, ?3)",
        rusqlite::params![leased, HASH, NOW],
    )
    .unwrap();

    let id = |raw: &str| SurfaceId(raw.to_owned());
    assert!(store.prune_unreferenced_desktop_surface(&id(loose)).unwrap());
    assert!(store.surface(&id(loose)).unwrap().is_none());
    for kept in [paired, leased, other_kind] {
        assert!(
            !store.prune_unreferenced_desktop_surface(&id(kept)).unwrap(),
            "{kept} must stay"
        );
        assert!(store.surface(&id(kept)).unwrap().is_some());
    }
    assert!(
        !store.prune_unreferenced_desktop_surface(&id(loose)).unwrap(),
        "idempotent"
    );
}
