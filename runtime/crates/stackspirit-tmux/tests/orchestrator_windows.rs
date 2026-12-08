//! Orchestrator terminal views live in their own session and never touch worker slots.
//! Runs against a private tmux server (`-L` socket plus a private `TMUX_TMPDIR`).

mod common;

use common::PrivateTmux;
use stackspirit_tmux::MANAGED_SESSION;
use stackspirit_tmux::orchestrator_windows::{ORCHESTRATOR_SESSION, ORCHESTRATOR_TAG};

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn list(private: &PrivateTmux, session: &str, format: &str) -> Vec<String> {
    let out = private.raw(&["list-windows", "-t", &format!("={session}"), "-F", format]);
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn window_option(private: &PrivateTmux, window_id: &str, option: &str) -> String {
    let out = private.raw(&["show-options", "-w", "-v", "-t", window_id, option]);
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn orchestrator_windows_never_occupy_or_renumber_worker_slots() {
    let Some(private) = PrivateTmux::new() else { return };
    let slots = private.tmux.ensure_slots(2).expect("ensure slots");
    let before = list(&private, MANAGED_SESSION, "#{window_index}|#{window_id}|#{window_name}");
    assert_eq!(before.len(), 2);

    let first = private
        .tmux
        .open_orchestrator_window("cloud", &argv(&["sh", "-c", "exec cat"]), None)
        .expect("open orchestrator window");
    let second = private
        .tmux
        .open_orchestrator_window("global", &argv(&["sh", "-c", "exec cat"]), None)
        .expect("open second orchestrator window");
    assert_ne!(first.window_id, second.window_id);

    // The worker session is byte-for-byte what it was: same slots, same ids, same names.
    let after = list(&private, MANAGED_SESSION, "#{window_index}|#{window_id}|#{window_name}");
    assert_eq!(before, after, "orchestrators must not change the worker slot numbering");
    assert_eq!(slots.len(), 2);

    // The orchestrators are in their own session with the `o:` prefix and the tag.
    let names = list(&private, ORCHESTRATOR_SESSION, "#{window_name}");
    assert_eq!(names, ["o:cloud", "o:global"]);
    assert_eq!(window_option(&private, &first.window_id, ORCHESTRATOR_TAG), "1");
    assert_eq!(window_option(&private, &first.window_id, "remain-on-exit"), "off");

    // Opening the same orchestrator again is idempotent.
    let again = private
        .tmux
        .open_orchestrator_window("cloud", &argv(&["sh", "-c", "exec cat"]), None)
        .expect("reopen");
    assert_eq!(again, first);
    let listed = private.tmux.list_orchestrator_windows().expect("list");
    assert_eq!(
        listed.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
        ["cloud", "global"]
    );
}

#[test]
fn kill_orchestrator_window_refuses_worker_slot_windows() {
    let Some(private) = PrivateTmux::new() else { return };
    let slots = private.tmux.ensure_slots(1).expect("ensure slots");
    let orchestrator = private
        .tmux
        .open_orchestrator_window("cloud", &argv(&["sh", "-c", "exec cat"]), None)
        .expect("open");

    assert!(
        private.tmux.kill_orchestrator_window(&slots[0].window_id).is_err(),
        "a worker slot window is not an orchestrator window"
    );
    assert_eq!(list(&private, MANAGED_SESSION, "#{window_id}").len(), 1);

    private
        .tmux
        .kill_orchestrator_window(&orchestrator.window_id)
        .expect("kill orchestrator window");
    assert!(
        private
            .tmux
            .list_orchestrator_windows()
            .map_or(true, |windows| windows.is_empty())
    );
    assert!(
        private
            .tmux
            .open_orchestrator_window("../x", &argv(&["true"]), None)
            .is_err()
    );
}
