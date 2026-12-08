//! Integration tests against a private tmux server.
//!
//! Each test uses `tmux -L stackspirit-test-<hex>`; the guard kills that server.

mod common;

use std::fs;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use common::PrivateTmux;
use stackspirit_tmux::{LayoutSpec, Tmux, TmuxError, WindowManager, WindowSpec};

fn sleep_spec() -> WindowSpec {
    WindowSpec {
        argv: vec!["sleep".to_owned(), "30".to_owned()],
        ..WindowSpec::default()
    }
}

fn layout_spec() -> LayoutSpec {
    let argv = || vec!["sleep".to_owned(), "30".to_owned()];
    LayoutSpec {
        board: argv(),
        supervisor: argv(),
        planner: argv(),
        keeper: argv(),
        inbox: argv(),
        cwd: None,
    }
}

fn poll_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    check()
}

#[test]
fn ensure_session_creates_and_is_idempotent() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-one").unwrap();
    assert!(guard.tmux.session_exists("stackspirit-one").unwrap());
    guard.tmux.ensure_session("stackspirit-one").unwrap();
    let windows = guard.tmux.list_windows("stackspirit-one").unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].name, "scratch");
    assert!(windows[0].tagged);
}

#[test]
fn ensure_layout_creates_fixed_windows_in_order() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    let spec = layout_spec();
    guard.tmux.ensure_layout("demo", &spec).unwrap();
    let first = guard.tmux.list_windows("stackspirit-demo").unwrap();
    let names: Vec<&str> = first.iter().map(|window| window.name.as_str()).collect();
    assert_eq!(names, vec!["board", "supervisor", "planner", "keeper", "inbox"]);
    assert_eq!(first[0].name, "board");
    assert!(first.windows(2).all(|pair| pair[0].index < pair[1].index));
    assert!(first.iter().all(|window| window.tagged));

    guard.tmux.ensure_layout("demo", &spec).unwrap();
    let second = guard.tmux.list_windows("stackspirit-demo").unwrap();
    assert_eq!(first, second);

    guard.tmux.ensure_session("stackspirit-demo").unwrap();
    let after_ensure = guard.tmux.list_windows("stackspirit-demo").unwrap();
    assert_eq!(first, after_ensure);
}

#[test]
fn new_window_tags_and_runs_command() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-hello").unwrap();
    let spec = WindowSpec {
        argv: vec!["sh".to_owned(), "-c".to_owned(), "echo hello; sleep 30".to_owned()],
        ..WindowSpec::default()
    };
    guard.tmux.new_window("stackspirit-hello", "job-hello", &spec).unwrap();
    let windows = guard.tmux.list_windows("stackspirit-hello").unwrap();
    let window = windows
        .iter()
        .find(|window| window.name == "job-hello")
        .expect("created window is listed");
    assert!(window.tagged);
    assert!(window.pane_pid.is_some());

    assert!(
        poll_until(|| {
            guard
                .tmux
                .capture_pane("stackspirit-hello", "job-hello", 200)
                .is_ok_and(|text| text.contains("hello"))
        }),
        "pane output did not contain hello"
    );
}

#[test]
fn capture_pane_drains_large_output() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-large").unwrap();
    let history = guard.raw(&["set-option", "-g", "history-limit", "5000"]);
    assert!(
        history.status.success(),
        "raw set-option failed: {}",
        String::from_utf8_lossy(&history.stderr)
    );

    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("DONE");
    let script = concat!(
        "i=0; while [ $i -lt 3000 ]; do ",
        "printf \"line-%04d-abcdefghijklmnopqrstuvwxyz0123456789\\n\" \"$i\"; ",
        "i=$((i+1)); done; touch DONE; sleep 60"
    );
    let spec = WindowSpec {
        argv: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
        cwd: Some(dir.path().to_path_buf()),
        env: Vec::new(),
    };
    guard.tmux.new_window("stackspirit-large", "job-large", &spec).unwrap();
    assert!(poll_until(|| marker.exists()), "large-output command did not finish");

    let captured = guard.tmux.capture_pane("stackspirit-large", "job-large", 2000).unwrap();
    assert!(captured.len() > 64 * 1024, "captured only {} bytes", captured.len());
    assert!(captured.contains("line-2999"), "last line was not captured");
    assert!(
        captured.lines().count() >= 1500,
        "captured only {} lines",
        captured.lines().count()
    );
}

#[test]
fn new_window_rejects_duplicate_and_empty_argv() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-dup").unwrap();
    guard
        .tmux
        .new_window("stackspirit-dup", "job-a", &sleep_spec())
        .unwrap();
    assert!(matches!(
        guard.tmux.new_window("stackspirit-dup", "job-a", &sleep_spec()),
        Err(TmuxError::WindowExists { .. })
    ));
    assert!(matches!(
        guard
            .tmux
            .new_window("stackspirit-dup", "job-empty", &WindowSpec::default()),
        Err(TmuxError::EmptyCommand)
    ));
}

#[test]
fn new_window_passes_special_characters_verbatim() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("OUT");
    let expected = "a b'c;$(x)";
    let spec = WindowSpec {
        argv: vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "printf '%s' \"$1\" > OUT".to_owned(),
            "x".to_owned(),
            expected.to_owned(),
        ],
        cwd: Some(dir.path().to_path_buf()),
        env: Vec::new(),
    };
    guard.tmux.ensure_session("stackspirit-special").unwrap();
    guard
        .tmux
        .new_window("stackspirit-special", "job-special", &spec)
        .unwrap();

    let mut content = String::new();
    let matched = poll_until(|| {
        if let Ok(text) = fs::read_to_string(&out) {
            content = text;
            content == expected
        } else {
            false
        }
    });
    assert!(matched, "OUT contained {content:?}");
}

#[test]
fn kill_window_kills_only_the_named_window() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-kill").unwrap();
    guard
        .tmux
        .new_window("stackspirit-kill", "job-a", &sleep_spec())
        .unwrap();
    guard
        .tmux
        .new_window("stackspirit-kill", "job-b", &sleep_spec())
        .unwrap();
    let windows = guard.tmux.list_windows("stackspirit-kill").unwrap();
    let survivor_pid = windows
        .iter()
        .find(|window| window.name == "job-b")
        .and_then(|window| window.pane_pid)
        .expect("job-b has a pane pid");

    guard.tmux.kill_window("stackspirit-kill", "job-a").unwrap();
    assert!(!guard.tmux.window_exists("stackspirit-kill", "job-a").unwrap());
    assert!(guard.tmux.window_exists("stackspirit-kill", "job-b").unwrap());
    let alive = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -0 {survivor_pid}"))
        .status()
        .expect("run kill -0");
    assert!(alive.success(), "surviving pane process exited");
}

#[test]
fn kill_window_refuses_untagged_window() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-tagged").unwrap();
    let out = guard.raw(&[
        "new-window",
        "-d",
        "-t",
        "stackspirit-tagged:",
        "-n",
        "foreign",
        "sleep 30",
    ]);
    assert!(
        out.status.success(),
        "raw new-window failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(matches!(
        guard.tmux.kill_window("stackspirit-tagged", "foreign"),
        Err(TmuxError::NotTagged { .. })
    ));
    assert!(guard.tmux.window_exists("stackspirit-tagged", "foreign").unwrap());
}

#[test]
fn kill_window_refuses_foreign_session() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    let out = guard.raw(&["new-session", "-d", "-s", "other", "-n", "foreign", "sleep 30"]);
    assert!(
        out.status.success(),
        "raw new-session failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(matches!(
        guard.tmux.kill_window("other", "foreign"),
        Err(TmuxError::ForeignSession(_))
    ));
    let check = guard.raw(&["has-session", "-t", "=other"]);
    assert!(check.status.success(), "foreign session was touched");
}

#[test]
fn kill_session_refuses_when_untagged_window_present() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-mixed").unwrap();
    let out = guard.raw(&[
        "new-window",
        "-d",
        "-t",
        "stackspirit-mixed:",
        "-n",
        "foreign",
        "sleep 30",
    ]);
    assert!(
        out.status.success(),
        "raw new-window failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(matches!(
        guard.tmux.kill_session("stackspirit-mixed"),
        Err(TmuxError::NotTagged { .. })
    ));
    assert!(guard.tmux.session_exists("stackspirit-mixed").unwrap());
    assert!(guard.tmux.window_exists("stackspirit-mixed", "foreign").unwrap());
}

#[test]
fn kill_session_kills_tagged_only_session() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-clean").unwrap();
    guard
        .tmux
        .new_window("stackspirit-clean", "job-one", &sleep_spec())
        .unwrap();
    guard.tmux.kill_session("stackspirit-clean").unwrap();
    assert!(!guard.tmux.session_exists("stackspirit-clean").unwrap());
}

#[test]
fn list_windows_missing_session_is_empty() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    let windows = guard.tmux.list_windows("stackspirit-nope").unwrap();
    assert!(windows.is_empty());
}

#[test]
fn window_name_reuse_after_kill() {
    let Some(guard) = PrivateTmux::new() else {
        return;
    };
    guard.tmux.ensure_session("stackspirit-reuse").unwrap();
    guard
        .tmux
        .new_window("stackspirit-reuse", "job-reuse", &sleep_spec())
        .unwrap();
    guard.tmux.kill_window("stackspirit-reuse", "job-reuse").unwrap();
    assert!(!guard.tmux.window_exists("stackspirit-reuse", "job-reuse").unwrap());

    guard
        .tmux
        .new_window("stackspirit-reuse", "job-reuse", &sleep_spec())
        .unwrap();
    let matches: Vec<_> = guard
        .tmux
        .list_windows("stackspirit-reuse")
        .unwrap()
        .into_iter()
        .filter(|window| window.name == "job-reuse")
        .collect();
    assert_eq!(matches.len(), 1);
    assert!(matches[0].tagged);
}

#[test]
fn kill_server_for_tests_refuses_default_socket() {
    let tmux = Tmux::with_binary(None, "/nonexistent");
    assert!(matches!(tmux.kill_server_for_tests(), Err(TmuxError::Refused(_))));
}

#[test]
fn attach_argv_includes_socket() {
    let plain = Tmux::new(None);
    assert_eq!(
        plain.attach_argv("stackspirit-demo"),
        vec!["tmux", "attach-session", "-t", "stackspirit-demo"]
    );
    let private = Tmux::new(Some("stackspirit-test-deadbeef".to_owned()));
    assert_eq!(
        private.attach_argv("stackspirit-demo"),
        vec![
            "tmux",
            "-L",
            "stackspirit-test-deadbeef",
            "attach-session",
            "-t",
            "stackspirit-demo"
        ]
    );
}

#[test]
fn home_socket_name_uses_stackspirit_prefix_and_stable_hash() {
    let dir = tempfile::tempdir().unwrap();
    let name = stackspirit_tmux::socket_name_for_home(dir.path());
    assert!(name.starts_with("stackspirit-"), "{name}");
    let hash = name.strip_prefix("stackspirit-").unwrap();
    assert_eq!(hash.len(), 16);
    assert!(u64::from_str_radix(hash, 16).is_ok());
    assert_eq!(name, stackspirit_tmux::socket_name_for_home(dir.path()));
    // FNV-1a of the canonical path; unchanged by the prefix rename.
    let canonical = fs::canonicalize(dir.path()).unwrap();
    let mut expected = 0xcbf2_9ce4_8422_2325_u64;
    for byte in canonical.to_string_lossy().as_bytes() {
        expected ^= u64::from(*byte);
        expected = expected.wrapping_mul(0x0000_0100_0000_01b3);
    }
    assert_eq!(hash, format!("{expected:016x}"));
}

#[test]
fn stale_server_record_is_refused_then_rewritten() {
    let home = tempfile::tempdir().unwrap();
    let tmux = Tmux::for_home_with_socket(home.path(), None);
    if !tmux.has_tmux() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let new_socket = tmux.socket_name().unwrap().to_owned();
    assert!(new_socket.starts_with("stackspirit-"));
    let stale = "stackspirit-stale-socket".to_owned();
    let record = home.path().join("tmux-server");
    // A server exists on the real socket, but the home carries a record naming another socket.
    tmux.ensure_session("stackspirit-legacy").unwrap();
    let stale_record = format!("socket={stale}\npid=1\n");
    fs::write(&record, &stale_record).unwrap();

    // The stale record is never trusted for destructive operations.
    assert!(matches!(
        tmux.kill_session("stackspirit-legacy"),
        Err(TmuxError::Refused(_))
    ));
    assert_eq!(fs::read_to_string(&record).unwrap(), stale_record);

    // The next ensure writes the current record.
    tmux.ensure_session("stackspirit-legacy").unwrap();
    let text = fs::read_to_string(&record).unwrap();
    assert!(text.starts_with(&format!("socket={new_socket}\n")), "{text}");
    assert!(!text.contains(&stale));
    tmux.kill_server_for_tests().ok();
}
