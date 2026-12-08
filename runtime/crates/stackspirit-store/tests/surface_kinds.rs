//! The surface kind CHECK lists widen on a home created before the qualified kinds existed.

use stackspirit_protocol::{SurfaceId, SurfaceKind};
use stackspirit_store::{NodePaths, Store};
use tempfile::tempdir;

#[test]
fn old_homes_widen_the_kind_checks_without_losing_rows() {
    let tmp = tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path().join("old"));
    paths.ensure().expect("paths");
    {
        let store = Store::open(&paths).expect("store");
        drop(store);
    }
    let db = paths.db_path();
    {
        // Rebuild the two tables the way a pre-change home has them: the narrow CHECK list.
        let conn = rusqlite::Connection::open(&db).expect("conn");
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        for table in ["surfaces", "leases"] {
            let sql: String = conn
                .query_row("SELECT sql FROM sqlite_master WHERE name = ?1", [table], |r| r.get(0))
                .unwrap();
            let narrow = sql
                .replace(",\n                   'antigravity','claude-desktop','cursor'", "")
                .replace(
                    ",\n                   'desktop','opencode-desktop','opencode-cli','opencode-web'",
                    "",
                )
                .replacen(
                    &format!("CREATE TABLE {table}"),
                    &format!("CREATE TABLE {table}_old"),
                    1,
                );
            conn.execute_batch(&format!(
                "{narrow}; INSERT INTO {table}_old SELECT * FROM {table}; DROP TABLE {table}; \
                 ALTER TABLE {table}_old RENAME TO {table};"
            ))
            .unwrap();
        }
        conn.execute(
            "INSERT INTO surfaces (id, kind, node, holder, created_at, last_seen_at, label)
             VALUES ('01HZZZZZZZZZZZZZZZZZZZZZZZ', 'opencode', 'local', 'mac', '2026-11-08T18:00:00Z', '2026-11-08T18:00:00Z', 'OpenCode · local')",
            [],
        )
        .unwrap();
        let rejected = conn.execute("UPDATE surfaces SET kind = 'opencode-desktop'", []);
        assert!(rejected.is_err(), "the narrow CHECK rejects the new kind");
    }
    let store = Store::open(&paths).expect("reopen widens");
    let id = SurfaceId("01HZZZZZZZZZZZZZZZZZZZZZZZ".to_owned());
    let row = store.surface(&id).unwrap().expect("row survived");
    assert_eq!(row.kind, SurfaceKind::Opencode);
    store
        .set_surface_kind(&id, SurfaceKind::OpencodeWeb)
        .expect("new kind accepted");
    store
        .set_surface_kind(&id, SurfaceKind::Antigravity)
        .expect("MCP client kind accepted");
    store.set_surface_kind(&id, SurfaceKind::OpencodeWeb).unwrap();
    drop(store);
    let again = Store::open(&paths).expect("idempotent reopen");
    assert_eq!(again.surface(&id).unwrap().unwrap().kind, SurfaceKind::OpencodeWeb);
}

#[test]
fn form_factor_column_is_additive_idempotent_and_drives_the_default_label() {
    use stackspirit_protocol::SurfaceFormFactor;
    let tmp = tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path().join("old"));
    paths.ensure().expect("paths");
    drop(Store::open(&paths).expect("store"));
    {
        // A pre-change home has no form_factor column.
        let conn = rusqlite::Connection::open(paths.db_path()).expect("conn");
        conn.execute_batch("ALTER TABLE surfaces DROP COLUMN form_factor;")
            .unwrap();
        conn.execute(
            "INSERT INTO surfaces (id, kind, node, holder, created_at, last_seen_at, label)
             VALUES ('01HZZZZZZZZZZZZZZZZZZZZZZZ', 'antigravity', 'macbook', 'mac', '2026-11-08T18:00:00Z', '2026-11-08T18:00:00Z', 'Antigravity · macbook')",
            [],
        )
        .unwrap();
    }
    let store = Store::open(&paths).expect("reopen adds the column");
    let id = SurfaceId("01HZZZZZZZZZZZZZZZZZZZZZZZ".to_owned());
    assert_eq!(store.surface_form_factor(&id).unwrap(), None);
    // Every client x form factor pair is plain data: no CHECK rebuild.
    for ff in [
        SurfaceFormFactor::Desktop,
        SurfaceFormFactor::Ide,
        SurfaceFormFactor::Cli,
    ] {
        store.set_surface_form_factor(&id, Some(ff)).expect("form factor");
        assert_eq!(store.surface_form_factor(&id).unwrap(), Some(ff));
        assert_eq!(
            store.surface_label(&id).unwrap().unwrap(),
            format!("Antigravity {} · macbook", ff.display_name())
        );
    }
    // An owner-chosen label survives a form factor change.
    store.set_surface_label(&id, Some("My IDE")).unwrap();
    store
        .set_surface_form_factor(&id, Some(SurfaceFormFactor::Web))
        .unwrap();
    assert_eq!(store.surface_label(&id).unwrap().as_deref(), Some("My IDE"));
    drop(store);
    let again = Store::open(&paths).expect("idempotent reopen");
    assert_eq!(again.surface_form_factor(&id).unwrap(), Some(SurfaceFormFactor::Web));
}
