//! `session_terminals` CRUD, cascade and additive creation on an existing v8 home.

use rusqlite::Connection;
use stackspirit_protocol::{NodeName, Session, SessionId, SessionState, Timestamp};
use stackspirit_store::{NodePaths, SessionTerminal, Store, TerminalMode};

fn ts(text: &str) -> Timestamp {
    Timestamp::parse(text).expect("timestamp")
}

fn session(store: &Store, id: &str) -> SessionId {
    let id = SessionId::parse(id).expect("session id");
    store
        .upsert_session(&Session {
            id: id.clone(),
            project: None,
            job_id: None,
            role: None,
            title: "t".to_owned(),
            parent_session_id: None,
            node: NodeName::parse("local").expect("node"),
            cwd: "/tmp".to_owned(),
            state: SessionState::Idle,
            executor: None,
            last_seq: 0,
            last_capsule_id: None,
            log_bytes: 0,
            created_at: ts("2026-01-01T00:00:00.000Z"),
            updated_at: ts("2026-01-01T00:00:00.000Z"),
        })
        .expect("session row");
    id
}

fn terminal(id: &SessionId, slot: Option<u32>, window: &str, index: u32, mode: TerminalMode) -> SessionTerminal {
    SessionTerminal {
        session_id: id.clone(),
        run_id: Some("run-1".to_owned()),
        node: "local".to_owned(),
        slot_index: slot,
        tmux_socket: "stackspirit".to_owned(),
        tmux_tmpdir: "/tmp/tmux-test".to_owned(),
        tmux_session: "stackspirit".to_owned(),
        tmux_window_id: window.to_owned(),
        window_index: index,
        mode,
        updated_at: ts("2026-02-01T00:00:00.000Z"),
    }
}

const A: &str = "01J00000000000000000000001";
const B: &str = "01J00000000000000000000002";

#[test]
fn upsert_read_update_list_and_delete() {
    let store = Store::open_memory().expect("memory store");
    let a = session(&store, A);
    let b = session(&store, B);
    assert!(store.session_terminal(&a).expect("read").is_none());

    store
        .upsert_session_terminal(&terminal(&a, Some(1), "@4", 1, TerminalMode::Watch))
        .expect("insert");
    assert_eq!(
        store.session_terminal(&a).expect("read").expect("row"),
        terminal(&a, Some(1), "@4", 1, TerminalMode::Watch)
    );

    // Upsert replaces the same session's row.
    let mut moved = terminal(&a, Some(2), "@5", 2, TerminalMode::Interactive);
    moved.updated_at = ts("2026-03-01T00:00:00.000Z");
    store.upsert_session_terminal(&moved).expect("update");
    assert_eq!(store.session_terminal(&a).unwrap().unwrap(), moved);
    assert_eq!(store.list_session_terminals().unwrap().len(), 1);

    // An overflow window has no slot.
    store
        .upsert_session_terminal(&terminal(&b, None, "@9", 9, TerminalMode::Interactive))
        .expect("overflow");
    assert_eq!(store.session_terminal(&b).unwrap().unwrap().slot_index, None);
    assert_eq!(
        store.session_terminal_for_slot("local", 2).unwrap().unwrap().session_id,
        a
    );
    assert!(store.session_terminal_for_slot("local", 7).unwrap().is_none());
    assert_eq!(store.list_session_terminals().unwrap().len(), 2);

    // The run is detached on completion but the pointer stays.
    assert!(
        store
            .clear_session_terminal_run(&a, ts("2026-04-01T00:00:00.000Z"))
            .unwrap()
    );
    let cleared = store.session_terminal(&a).unwrap().unwrap();
    assert_eq!(cleared.run_id, None);
    assert_eq!(cleared.tmux_window_id, "@5");

    // Reusing a slot drops the earlier session's row for it.
    assert_eq!(store.delete_stale_slot_terminals("local", 2, &b).unwrap(), 1);
    assert!(store.session_terminal(&a).unwrap().is_none());

    assert!(store.delete_session_terminal(&b).unwrap());
    assert!(!store.delete_session_terminal(&b).unwrap());
}

#[test]
fn deleting_the_session_cascades_and_a_bad_mode_is_rejected() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path());
    let store = Store::open(&paths).expect("store");
    let a = session(&store, A);
    store
        .upsert_session_terminal(&terminal(&a, Some(1), "@4", 1, TerminalMode::Watch))
        .expect("insert");
    assert_eq!(store.list_session_terminals().unwrap().len(), 1);

    let conn = Connection::open(paths.db_path()).expect("raw open");
    conn.pragma_update(None, "foreign_keys", "ON").expect("fk on");
    let bad = conn.execute("UPDATE session_terminals SET mode = 'bogus' WHERE session_id = ?1", [A]);
    assert!(bad.is_err(), "CHECK (mode IN ('watch','interactive'))");
    conn.execute("DELETE FROM sessions WHERE id = ?1", [A])
        .expect("delete session");
    assert!(store.list_session_terminals().unwrap().is_empty(), "ON DELETE CASCADE");
}

#[test]
fn an_existing_home_without_the_table_gains_it_on_open() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let paths = NodePaths::new(tmp.path());
    drop(Store::open(&paths).expect("create home"));
    {
        let conn = Connection::open(paths.db_path()).expect("raw open");
        conn.execute_batch("DROP TABLE session_terminals").expect("drop table");
    }
    let store = Store::open(&paths).expect("reopen adds the table");
    assert_eq!(store.global_schema_version().unwrap(), 8, "no version bump");
    assert!(store.list_session_terminals().unwrap().is_empty());
    let conn = Connection::open(paths.db_path()).expect("raw open");
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'session_terminals'",
            [],
            |row| row.get(0),
        )
        .expect("table sql");
    assert!(
        sql.contains("STRICT") && sql.contains("CHECK (mode IN ('watch', 'interactive'))"),
        "{sql}"
    );
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
}
