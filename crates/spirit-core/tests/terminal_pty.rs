//! Embedded terminal PTY end to end against a local fake `stackspirit`: `open`, `resize`,
//! read-only `write` rejection, an interactive `write` round trip, and `close`/shutdown cleanup.
//!
//! Hermetic: no network, no ssh, no tmux. The manager spawns `stackspirit terminal attach ...`
//! by name, so a fake `stackspirit` must come first on `PATH` (a test cannot change its own
//! environment: `unsafe_code = forbid`). Without it the tests print `SKIP`;
//! `scripts/verify-embedded-terminal.sh` provides the fake and fails on any SKIP.
//!
//! The fake answers `--e2e-fake` (so the tests can tell it from a real engine), and for
//! `terminal attach <id> --readonly|--interactive` prints `FAKE-ATTACH <id> <flag>` and then
//! sleeps (read-only) or `cat`s (interactive).

use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use spirit_core::error::SpiritErrorCode;
use spirit_core::terminal::{
    AttachTransport, TerminalEvent, TerminalManager, TerminalMode, TerminalSessionInfo,
};

fn fake_engine() -> bool {
    let ok = Command::new("stackspirit")
        .arg("--e2e-fake")
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("FAKE-E2E"));
    if !ok {
        eprintln!("SKIP: fake stackspirit not on PATH; run scripts/verify-embedded-terminal.sh");
    }
    ok
}

fn manager() -> (TerminalManager, Receiver<TerminalEvent>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let manager = TerminalManager::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    (manager, rx)
}

fn info(session: &str, slot: Option<u32>, window: u32) -> TerminalSessionInfo {
    TerminalSessionInfo {
        session_id: session.to_owned(),
        node: "local".to_owned(),
        slot_index: slot,
        window_index: window,
        mode: "watch".to_owned(),
        alive: true,
        can_takeover: true,
        can_resume: false,
        attach_hint: String::new(),
    }
}

fn saw(rx: &Receiver<TerminalEvent>, id: &str, needle: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut text = String::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(TerminalEvent::Data {
                terminal_id, data, ..
            }) if terminal_id == id => {
                text.push_str(&String::from_utf8_lossy(&STANDARD.decode(data).unwrap()));
                if text.contains(needle) {
                    return true;
                }
            }
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

fn exited(rx: &Receiver<TerminalEvent>, id: &str) -> bool {
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(10)) {
        if matches!(&event, TerminalEvent::Exit { terminal_id, .. } if terminal_id == id) {
            return true;
        }
    }
    false
}

#[test]
fn open_reports_slot_and_window_and_streams_the_attach() {
    if !fake_engine() {
        return;
    }
    let (manager, rx) = manager();
    let opened = manager
        .open(
            &AttachTransport::Local,
            &info("ses-01", Some(2), 2),
            TerminalMode::ReadOnly,
            100,
            30,
        )
        .unwrap();
    assert_eq!((opened.slot_index, opened.window_index), (Some(2), 2));
    assert_eq!(opened.mode, TerminalMode::ReadOnly);
    assert!(saw(
        &rx,
        &opened.terminal_id,
        "FAKE-ATTACH ses-01 --readonly"
    ));
    assert_eq!(manager.live_count(), 1);

    let overflow = manager
        .open(
            &AttachTransport::Local,
            &info("ses-02", None, 5),
            TerminalMode::ReadOnly,
            80,
            24,
        )
        .unwrap();
    assert_eq!((overflow.slot_index, overflow.window_index), (None, 5));
}

#[test]
fn open_and_resize_validate_dimensions_and_ids() {
    if !fake_engine() {
        return;
    }
    let (manager, _rx) = manager();
    for (cols, rows) in [(0, 24), (80, 0), (u16::MAX, 24)] {
        let err = manager
            .open(
                &AttachTransport::Local,
                &info("ses-01", Some(1), 1),
                TerminalMode::ReadOnly,
                cols,
                rows,
            )
            .unwrap_err();
        assert_eq!(err.code, SpiritErrorCode::InvalidInput, "{cols}x{rows}");
    }
    let err = manager
        .open(
            &AttachTransport::Local,
            &info("a;b", Some(1), 1),
            TerminalMode::ReadOnly,
            80,
            24,
        )
        .unwrap_err();
    assert_eq!(err.code, SpiritErrorCode::InvalidInput);
    assert_eq!(
        manager.live_count(),
        0,
        "nothing spawned for rejected opens"
    );
    assert_eq!(
        manager.resize("missing", 80, 24).unwrap_err().code,
        SpiritErrorCode::NotFound
    );

    let opened = manager
        .open(
            &AttachTransport::Local,
            &info("ses-01", Some(1), 1),
            TerminalMode::ReadOnly,
            80,
            24,
        )
        .unwrap();
    manager.resize(&opened.terminal_id, 120, 40).unwrap();
    assert_eq!(
        manager.resize(&opened.terminal_id, 0, 40).unwrap_err().code,
        SpiritErrorCode::InvalidInput
    );
}

#[test]
fn read_only_write_is_rejected_and_nothing_reaches_the_session() {
    if !fake_engine() {
        return;
    }
    let (manager, rx) = manager();
    let opened = manager
        .open(
            &AttachTransport::Local,
            &info("ses-ro", Some(1), 1),
            TerminalMode::ReadOnly,
            80,
            24,
        )
        .unwrap();
    assert!(saw(
        &rx,
        &opened.terminal_id,
        "FAKE-ATTACH ses-ro --readonly"
    ));
    let err = manager
        .write(&opened.terminal_id, b"typed-secret\n")
        .unwrap_err();
    assert_eq!(err.code, SpiritErrorCode::Refused);
    assert!(
        !saw_briefly(&rx, &opened.terminal_id, "typed-secret"),
        "rejected bytes must never be echoed back"
    );
}

fn saw_briefly(rx: &Receiver<TerminalEvent>, id: &str, needle: &str) -> bool {
    let mut text = String::new();
    while let Ok(event) = rx.recv_timeout(Duration::from_millis(400)) {
        if let TerminalEvent::Data {
            terminal_id, data, ..
        } = event
            && terminal_id == id
        {
            text.push_str(&String::from_utf8_lossy(&STANDARD.decode(data).unwrap()));
        }
    }
    text.contains(needle)
}

#[test]
fn interactive_write_round_trips_through_the_fake_cli() {
    if !fake_engine() {
        return;
    }
    let (manager, rx) = manager();
    let opened = manager
        .open(
            &AttachTransport::Local,
            &info("ses-rw", Some(1), 1),
            TerminalMode::Interactive,
            80,
            24,
        )
        .unwrap();
    assert!(saw(
        &rx,
        &opened.terminal_id,
        "FAKE-ATTACH ses-rw --interactive"
    ));
    manager.write(&opened.terminal_id, b"ping-42\n").unwrap();
    assert!(saw(&rx, &opened.terminal_id, "ping-42"));
    assert_eq!(
        manager
            .write(&opened.terminal_id, &vec![b'x'; 1 << 20])
            .unwrap_err()
            .code,
        SpiritErrorCode::InvalidInput,
        "oversized writes are refused"
    );
}

#[test]
fn close_and_shutdown_clean_up_every_terminal() {
    if !fake_engine() {
        return;
    }
    let (manager, rx) = manager();
    let manager = Arc::new(manager);
    let a = manager
        .open(
            &AttachTransport::Local,
            &info("ses-a", Some(1), 1),
            TerminalMode::Interactive,
            80,
            24,
        )
        .unwrap();
    let b = manager
        .open(
            &AttachTransport::Local,
            &info("ses-b", Some(2), 2),
            TerminalMode::ReadOnly,
            80,
            24,
        )
        .unwrap();
    assert_eq!(manager.live_count(), 2);

    manager.close(&a.terminal_id);
    manager.close(&a.terminal_id); // idempotent
    assert_eq!(manager.live_count(), 1);
    assert_eq!(
        manager.write(&a.terminal_id, b"x").unwrap_err().code,
        SpiritErrorCode::NotFound
    );
    assert!(
        exited(&rx, &a.terminal_id),
        "closing kills the attach and reports exit"
    );

    manager.close_all();
    assert_eq!(manager.live_count(), 0);
    assert!(exited(&rx, &b.terminal_id));
}
