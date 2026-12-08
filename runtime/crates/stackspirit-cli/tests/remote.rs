//! `--node` tests: pure ssh argv construction and the exit-7 remote failure path.
//!
//! The control-machine tests live in the separate `control` test target.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use stackspirit_cli::remote::{REMOTE_COMMAND, build_ssh_argv, strip_home_flag};
use stackspirit_protocol::{Node, NodeName};
use stackspirit_store::{NodePaths, Store};

#[test]
fn strip_home_flag_removes_both_forms() {
    let args = vec![
        "--home".to_owned(),
        "/tmp/local".to_owned(),
        "--json".to_owned(),
        "--home=/tmp/other".to_owned(),
        "status".to_owned(),
    ];
    assert_eq!(strip_home_flag(&args), vec!["--json".to_owned(), "status".to_owned()]);
}

#[test]
fn node_ssh_argv_quoting() {
    let args = vec![
        "job".to_owned(),
        "add".to_owned(),
        "--title".to_owned(),
        "a b's $HOME".to_owned(),
        String::new(),
    ];
    let argv = build_ssh_argv("vps.example", &args, false);
    assert_eq!(
        argv,
        vec![
            "ssh".to_owned(),
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            "ConnectTimeout=10".to_owned(),
            "vps.example".to_owned(),
            format!("{REMOTE_COMMAND} 'job' 'add' '--title' 'a b'\\''s $HOME' ''"),
        ]
    );
    assert!(!argv.iter().any(|part| part == "-t"));

    let interactive = build_ssh_argv("vps.example", &["attach".to_owned()], true);
    assert_eq!(
        interactive,
        vec![
            "ssh".to_owned(),
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            "ConnectTimeout=10".to_owned(),
            "-t".to_owned(),
            "vps.example".to_owned(),
            format!("{REMOTE_COMMAND} 'attach'"),
        ]
    );
}

#[test]
fn node_flag_remote_failure_exit_7() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = NodePaths::new(home.path());
    let store = Store::open(&paths).expect("store opens");
    let now = store.clock().now();
    store
        .upsert_node(&Node {
            name: NodeName::parse("vps").expect("slug"),
            ssh_target: Some("fake.example".to_owned()),
            is_local: false,
            capabilities: serde_json::json!({}),
            last_seen_at: None,
            created_at: now,
        })
        .expect("node row");

    let bin = tempfile::tempdir().expect("fake bin");
    let ssh = bin.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nexit 255\n").expect("fake ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path_value = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());

    let output = Command::new(env!("CARGO_BIN_EXE_stackspirit"))
        .current_dir(bin.path())
        .env("TMUX_TMPDIR", home.path().join("tmux"))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("PATH", path_value)
        .arg("--home")
        .arg(home.path())
        .args(["--json", "--node", "vps", "job", "ls"])
        .output()
        .expect("run stackspirit");
    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON error on stdout");
    assert_eq!(value["error"]["kind"], "remote");
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("fake.example"),
        "{value}"
    );
}

#[test]
fn node_flag_forwards_original_args_without_argv0() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = NodePaths::new(home.path());
    let store = Store::open(&paths).expect("store opens");
    let now = store.clock().now();
    store
        .upsert_node(&Node {
            name: NodeName::parse("vps").expect("slug"),
            ssh_target: Some("fake.example".to_owned()),
            is_local: false,
            capabilities: serde_json::json!({}),
            last_seen_at: None,
            created_at: now,
        })
        .expect("node row");

    let bin = tempfile::tempdir().expect("fake bin");
    let ssh = bin.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FAKE_SSH_ARGS\"\nexit 0\n").expect("fake ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path_value = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
    let args_file = bin.path().join("ssh-args");

    let output = Command::new(env!("CARGO_BIN_EXE_stackspirit"))
        .current_dir(bin.path())
        .env("TMUX_TMPDIR", home.path().join("tmux"))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("PATH", path_value)
        .env("FAKE_SSH_ARGS", &args_file)
        .arg("--home")
        .arg(home.path())
        .args(["--node", "vps", "job", "ls"])
        .output()
        .expect("run stackspirit");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let recorded = std::fs::read_to_string(&args_file).expect("fake ssh recorded its argv");
    let lines: Vec<&str> = recorded.lines().collect();
    assert!(lines.contains(&"fake.example"), "{recorded:?}");
    let remote = lines.last().expect("remote command line");
    assert_eq!(
        *remote,
        format!("{REMOTE_COMMAND} '--home' '{}' 'job' 'ls'", home.path().display())
    );
    assert!(
        !recorded.contains(env!("CARGO_BIN_EXE_stackspirit")),
        "argv[0] leaked into the remote command: {recorded:?}"
    );
}

#[test]
fn node_flag_redirects_doctor_over_ssh() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = NodePaths::new(home.path());
    let store = Store::open(&paths).expect("store opens");
    let now = store.clock().now();
    store
        .upsert_node(&Node {
            name: NodeName::parse("vps").expect("slug"),
            ssh_target: Some("fake.example".to_owned()),
            is_local: false,
            capabilities: serde_json::json!({}),
            last_seen_at: None,
            created_at: now,
        })
        .expect("node row");

    let bin = tempfile::tempdir().expect("fake bin");
    let ssh = bin.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FAKE_SSH_ARGS\"\nexit 0\n").expect("fake ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path_value = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
    let args_file = bin.path().join("doctor-ssh-args");

    let output = Command::new(env!("CARGO_BIN_EXE_stackspirit"))
        .current_dir(bin.path())
        .env("TMUX_TMPDIR", home.path().join("tmux"))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("PATH", path_value)
        .env("FAKE_SSH_ARGS", &args_file)
        .arg("--home")
        .arg(home.path())
        .args(["--node", "vps", "doctor"])
        .output()
        .expect("run stackspirit");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("doctor: ok"), "doctor ran locally: {stdout}");
    let recorded = std::fs::read_to_string(&args_file).expect("fake ssh was not invoked");
    let remote = recorded.lines().last().expect("remote command line");
    assert_eq!(
        *remote,
        format!("{REMOTE_COMMAND} '--home' '{}' 'doctor'", home.path().display())
    );
}

#[test]
fn node_flag_returns_remote_exit_code_and_ignores_local_node() {
    let home = tempfile::tempdir().expect("temp home");
    let paths = NodePaths::new(home.path());
    let store = Store::open(&paths).expect("store opens");
    let now = store.clock().now();
    for (name, target, local) in [("vps", Some("fake.example"), false), ("here", None, true)] {
        store
            .upsert_node(&Node {
                name: NodeName::parse(name).expect("slug"),
                ssh_target: target.map(str::to_owned),
                is_local: local,
                capabilities: serde_json::json!({}),
                last_seen_at: None,
                created_at: now,
            })
            .expect("node row");
    }

    let bin = tempfile::tempdir().expect("fake bin");
    let ssh = bin.path().join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nexit 42\n").expect("fake ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let path_value = format!("{}:{}", bin.path().display(), std::env::var("PATH").unwrap_or_default());
    let output = Command::new(env!("CARGO_BIN_EXE_stackspirit"))
        .current_dir(bin.path())
        .env("TMUX_TMPDIR", home.path().join("tmux"))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("PATH", path_value)
        .arg("--home")
        .arg(home.path())
        .args(["--node", "vps", "status"])
        .output()
        .expect("run stackspirit");
    assert_eq!(output.status.code(), Some(42));

    // A local node is not redirected: the fleet read model runs locally against the empty
    // home, so the fake ssh (which exits 42) is never spawned.
    let output = Command::new(env!("CARGO_BIN_EXE_stackspirit"))
        .current_dir(bin.path())
        .env("TMUX_TMPDIR", home.path().join("tmux"))
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .arg("--home")
        .arg(home.path())
        .args(["--node", "here", "status"])
        .output()
        .expect("run stackspirit");
    assert_eq!(
        output.status.code(),
        Some(0),
        "a local status must run locally, not spawn ssh; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs the constructed remote command string under a non-login `sh -c` (as sshd does) with
/// only `~/.local/bin` or `~/.cargo/bin` holding `stackspirit`.
fn run_remote_string(bin_dir: &str, args: &[String]) -> (String, String, bool) {
    let home = tempfile::tempdir().expect("temp home");
    let dir = home.path().join(bin_dir);
    std::fs::create_dir_all(&dir).expect("bin dir");
    let script = dir.join("stackspirit");
    std::fs::write(&script, "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\n").expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let argv = build_ssh_argv("vps.example", args, false);
    let remote = argv.last().expect("remote command");
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(remote)
        .env("HOME", home.path())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("run remote command");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

#[test]
fn remote_command_resolves_stackspirit_in_user_bin_dirs() {
    let args = vec![
        "--json".to_owned(),
        "job".to_owned(),
        "a b's $HOME; echo pwned".to_owned(),
    ];
    for dir in [".local/bin", ".cargo/bin"] {
        let (stdout, stderr, ok) = run_remote_string(dir, &args);
        assert!(ok, "{dir}: stackspirit not resolved: {stderr}");
        assert!(!stderr.contains("not found"), "{dir}: {stderr}");
        // Arguments arrive byte-exact (no injection) and stdout carries only the command output.
        assert_eq!(stdout, "--json\njob\na b's $HOME; echo pwned\n", "{dir}");
    }
}

#[test]
fn remote_command_does_not_depend_on_login_shell_noise() {
    // The command must not request a login/interactive shell, which is what sources rc files.
    let argv = build_ssh_argv("vps.example", &["--json".to_owned(), "status".to_owned()], false);
    let remote = argv.last().expect("remote command");
    assert!(remote.starts_with("PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\" stackspirit "));
    assert!(!remote.contains("bash -l") && !remote.contains("-lc") && !remote.contains("-ic"));
    assert!(!argv.iter().any(|part| part == "-t"));
}
