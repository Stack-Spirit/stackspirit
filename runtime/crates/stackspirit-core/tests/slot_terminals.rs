//! Dispatch pins automated workers to fixed slots `1..N` and records `session_terminals`.
//!
//! Hermetic: the `FakeWindows` manager stands in for tmux.

#[path = "loops_support.rs"]
mod h;

use std::sync::Arc;

use h::*;
use stackspirit_protocol::{HarnessKind, JobKind, Role};
use stackspirit_store::TerminalMode;

#[test]
fn dispatch_assigns_slots_and_records_session_terminals() {
    let adapter = Arc::new(ScriptAdapter::always(HarnessKind::Opencode, ScriptAction::ok("done")));
    let node = TestNode::with_adapter_config(false, adapter, |config| {
        config.node.max_workers = 2;
    });
    let a = node.insert_job("slot-a", JobKind::Build, Role::Worker, Some(vec![]));
    let mut supervisor = node.supervisor();
    node.tick_until(&mut supervisor, 20, |_| !node.windows.slots().is_empty());

    let slots = node.windows.slots();
    assert_eq!(
        slots.keys().copied().collect::<Vec<_>>(),
        [1, 2],
        "fixed slots 1..N, never more"
    );
    let slot = &slots[&1];
    assert!(slot.assignments >= 1);
    assert_eq!(
        slot.argv[..3],
        ["stackspirit", "__window", "job"],
        "slot runs the CLI follower, not raw JSON"
    );
    assert!(
        node.windows.overflow_windows().is_empty(),
        "automated workers never use N+1"
    );

    let store = node.store();
    let session = latest_session_of(&store, &a.id);
    let row = store
        .session_terminal(&session)
        .expect("read terminal")
        .expect("session_terminals row for the slot");
    assert_eq!(row.slot_index, Some(1));
    assert_eq!(row.window_index, 1);
    assert_eq!(row.mode, TerminalMode::Watch);
    assert_eq!(row.tmux_session, "stackspirit");
    assert_eq!(row.tmux_window_id, slot.window_id);
    assert_eq!(row.tmux_socket, "fake-socket");
}

fn latest_session_of(
    store: &stackspirit_store::Store,
    job: &stackspirit_protocol::JobId,
) -> stackspirit_protocol::SessionId {
    store
        .list_sessions(&stackspirit_store::SessionFilter {
            job_id: Some(job.clone()),
            limit: Some(1),
            ..stackspirit_store::SessionFilter::default()
        })
        .expect("sessions")
        .into_iter()
        .next()
        .expect("session")
        .id
}
