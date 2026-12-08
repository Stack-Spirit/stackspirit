//! Managed fixed-slot windows, against a private tmux server (`-L stackspirit-test-<hex>` plus a private
//! `TMUX_TMPDIR`); the guard kills that server on drop.

mod common;

use std::thread;
use std::time::{Duration, Instant};

use common::PrivateTmux;
use stackspirit_tmux::{MANAGED_SESSION, TmuxError};

fn poll_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn indexes(private: &PrivateTmux) -> Vec<String> {
    let out = private.raw(&["list-windows", "-t", MANAGED_SESSION, "-F", "#{window_index}"]);
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn session_option(private: &PrivateTmux, option: &str) -> String {
    let out = private.raw(&["show-options", "-v", "-t", MANAGED_SESSION, option]);
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn ensure_slots_creates_fixed_numbered_windows_and_is_idempotent() {
    let Some(private) = PrivateTmux::new() else { return };
    let first = private.tmux.ensure_slots(3).expect("ensure slots");
    assert_eq!(first.len(), 3);
    assert_eq!(first.iter().map(|s| s.window_index).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(first.iter().all(|s| s.window_id.starts_with('@')));
    assert_eq!(indexes(&private), ["1", "2", "3"], "holder window must be gone");

    let second = private.tmux.ensure_slots(3).expect("ensure again");
    assert_eq!(first, second, "window ids are stable");

    assert_eq!(session_option(&private, "base-index"), "1");
    assert_eq!(session_option(&private, "history-limit"), "20000");
    assert_eq!(session_option(&private, "mouse"), "on");
    assert_eq!(session_option(&private, "set-titles"), "on");
    for slot in &first {
        assert!(private.tmux.is_managed_window(&slot.window_id).unwrap());
    }

    // Growing the slot count only adds windows.
    let grown = private.tmux.ensure_slots(4).expect("grow");
    assert_eq!(grown.len(), 4);
    assert_eq!(grown[..3], first[..]);
}

#[test]
fn assign_slot_reuses_the_window_in_place_and_clears_history() {
    let Some(private) = PrivateTmux::new() else { return };
    let slots = private.tmux.ensure_slots(2).expect("ensure slots");
    let before = slots[0].clone();

    // First job prints plenty of scrollback, then exits; the window stays (remain-on-exit).
    let noisy = argv(&[
        "sh",
        "-c",
        "i=0; while [ $i -lt 200 ]; do echo old-job-line-$i; i=$((i+1)); done",
    ]);
    let assigned = private
        .tmux
        .assign_slot(1, "1:job-a", &noisy, None)
        .expect("assign first job");
    assert_eq!(assigned, before, "same window id and index after assign");
    assert!(poll_until(|| {
        private
            .tmux
            .managed_window_state(&before.window_id)
            .ok()
            .flatten()
            .is_some_and(|s| s.pane_dead)
    }));
    assert!(private.tmux.window_history_size(&before.window_id).unwrap() > 0);
    private.tmux.mark_slot_done(1, "1:job-a (done)").expect("mark done");
    let name = private.raw(&["display-message", "-p", "-t", &before.window_id, "#{window_name}"]);
    assert_eq!(String::from_utf8_lossy(&name.stdout).trim(), "1:job-a (done)");
    // The final screen is still visible after the job finished.
    assert!(
        private
            .tmux
            .window_screen(&before.window_id)
            .unwrap()
            .contains("old-job-line-199")
    );

    // Next job claims the slot: scrollback is cleared and the new job starts cleanly.
    let next = private
        .tmux
        .assign_slot(1, "1:job-b", &argv(&["sh", "-c", "echo new-job; exec cat"]), None)
        .expect("assign second job");
    assert_eq!(next, before);
    assert!(poll_until(|| private
        .tmux
        .window_screen(&before.window_id)
        .unwrap()
        .contains("new-job")));
    assert_eq!(private.tmux.window_history_size(&before.window_id).unwrap(), 0);
    assert!(
        !private
            .tmux
            .window_screen(&before.window_id)
            .unwrap()
            .contains("old-job-line")
    );
    assert_eq!(indexes(&private), ["1", "2"], "no stale windows accumulate");
}

#[test]
fn overflow_window_sits_above_the_slots_and_closes_on_exit() {
    let Some(private) = PrivateTmux::new() else { return };
    private.tmux.ensure_slots(2).expect("ensure slots");
    let overflow = private
        .tmux
        .open_overflow_window(2, "resume-x", &argv(&["sleep", "30"]), None)
        .expect("open overflow");
    assert_eq!(overflow.window_index, 3);
    let state = private
        .tmux
        .managed_window_state(&overflow.window_id)
        .unwrap()
        .expect("state");
    assert!(state.tagged && state.overflow && !state.pane_dead);
    let remain = private.raw(&["show-options", "-w", "-v", "-t", &overflow.window_id, "remain-on-exit"]);
    assert_eq!(String::from_utf8_lossy(&remain.stdout).trim(), "off");

    // Ending the process closes the window automatically; the slots are untouched.
    private.raw(&["kill-pane", "-t", &overflow.window_id]);
    assert!(poll_until(|| private
        .tmux
        .managed_window_state(&overflow.window_id)
        .unwrap()
        .is_none()));
    assert_eq!(indexes(&private), ["1", "2"]);

    // A short-lived process closes by itself.
    let quick = private
        .tmux
        .open_overflow_window(2, "quick", &argv(&["sh", "-c", "sleep 0.3"]), None)
        .expect("open quick");
    assert_eq!(quick.window_index, 3, "the freed overflow index is reused above N");
    assert!(poll_until(|| private
        .tmux
        .managed_window_state(&quick.window_id)
        .unwrap()
        .is_none()));
    assert_eq!(indexes(&private), ["1", "2"]);
}

#[test]
fn untagged_slot_window_is_never_adopted_or_recycled() {
    let Some(private) = PrivateTmux::new() else { return };
    private.tmux.ensure_slots(1).expect("ensure");
    // Replace slot 1 with a foreign window at the same index.
    private.raw(&["new-window", "-d", "-t", &format!("{MANAGED_SESSION}:2"), "sleep", "30"]);
    private.raw(&["kill-window", "-t", &format!("{MANAGED_SESSION}:1")]);
    private.raw(&[
        "move-window",
        "-s",
        &format!("{MANAGED_SESSION}:2"),
        "-t",
        &format!("{MANAGED_SESSION}:1"),
    ]);
    assert!(matches!(
        private.tmux.assign_slot(1, "1:evil", &argv(&["sleep", "1"]), None),
        Err(TmuxError::NotTagged { .. })
    ));
    assert!(matches!(private.tmux.ensure_slots(1), Err(TmuxError::NotTagged { .. })));
}

#[test]
fn attach_window_argv_matches_the_documented_command() {
    let Some(private) = PrivateTmux::new() else { return };
    let argv = private
        .tmux
        .attach_window_argv(MANAGED_SESSION, "@4", true)
        .expect("argv");
    let joined = argv.join(" ");
    assert!(
        joined.contains(&format!("TMUX_TMPDIR={}", private.dir.path().display())),
        "{joined}"
    );
    assert!(
        joined.contains(&format!(
            "tmux -L {} attach-session -r -t stackspirit ; select-window -t @4",
            private.socket
        )),
        "{joined}"
    );
    let rw = private
        .tmux
        .attach_window_argv(MANAGED_SESSION, "@4", false)
        .unwrap()
        .join(" ");
    assert!(!rw.contains(" -r "));
    assert!(
        private
            .tmux
            .attach_window_argv(MANAGED_SESSION, "4; kill-server", false)
            .is_err()
    );
}
