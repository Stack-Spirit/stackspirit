//! Home, agent and control directory resolution, `home migrate --move` and `doctor`. Hermetic:
//! every test uses a temporary `$HOME` and a private tmux directory; nothing reads the real
//! home, starts tmux or touches the network.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use stackspirit_store::{NodePaths, Store};

const BIN: &str = env!("CARGO_BIN_EXE_stackspirit");

/// Fake tools doctor invokes; every one answers `--version` and nothing touches a real harness.
const FAKE_TOOLS: &[(&str, &str)] = &[
    ("git", "#!/bin/sh\necho 'git version 9.9.9'\nexit 0\n"),
    ("tmux", "#!/bin/sh\necho 'tmux 9.9'\nexit 0\n"),
    (
        "df",
        "#!/bin/sh\necho 'Filesystem 1024-blocks Used Available Capacity Mounted on'\necho '/dev/fake 9999999 1 8000000 1% /'\nexit 0\n",
    ),
    ("claude", "#!/bin/sh\necho '2.1.0 (Claude Code)'\nexit 0\n"),
    ("opencode", "#!/bin/sh\necho 'opencode 2.0.0'\nexit 0\n"),
];

/// Returns a process-wide directory of fake tools used as the only `PATH` entry.
fn fake_path() -> &'static Path {
    use std::os::unix::fs::PermissionsExt;
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().expect("fake bin");
        for (name, body) in FAKE_TOOLS {
            let path = dir.path().join(name);
            std::fs::write(&path, body).expect("fake script");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        // Liveness probes shell out to `kill -0`; the wrapper keeps `PATH` free of real harnesses.
        // Use the POSIX `/bin/sh` builtin `kill` so it works on both Linux (`/usr/bin/kill`)
        // and macOS (`/bin/kill`).
        let kill = dir.path().join("kill");
        std::fs::write(&kill, "#!/bin/sh\nkill \"$@\"\n").expect("kill wrapper");
        std::fs::set_permissions(&kill, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        dir
    })
    .path()
}

/// Runs `stackspirit` with `HOME=home`, no home variables and a private tmux directory.
fn run(home: &Path, env: &[(&str, &str)], args: &[&str]) -> Output {
    let tmux = home.join(".tmux-private");
    std::fs::create_dir_all(&tmux).expect("private tmux dir");
    let mut command = Command::new(BIN);
    command
        .args(args)
        .current_dir(home)
        .env_remove("STACKSPIRIT_HOME")
        .env_remove("STACKSPIRIT_AGENT_HOME")
        .env_remove("STACKSPIRIT_CONTROL_HOME")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", home)
        .env("PATH", fake_path())
        .env("TMUX_TMPDIR", &tmux);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run stackspirit")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Creates a real home (a database) at `path`.
fn make_home(path: &Path) {
    std::fs::create_dir_all(path).expect("home dir");
    Store::open(&NodePaths::new(path)).expect("store opens");
    assert!(path.join("stackspirit.db").is_file());
}

fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Returns the `doctor --json` check named `name`.
fn doctor_check(home: &Path, env: &[(&str, &str)], name: &str) -> Option<serde_json::Value> {
    let output = run(home, env, &["--json", "doctor"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "doctor json: {error}\n{}\n{}",
            text(&output.stdout),
            text(&output.stderr)
        )
    });
    report["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == name)
        .cloned()
}

/// Recursive snapshot (kind, size, mtime, link target) of everything under `dir` except the
/// private tmux directory, so a dry run that creates or touches any nested file is caught.
fn snapshot(dir: &Path) -> std::collections::BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".tmux-private") {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).expect("metadata");
            let mtime = meta.modified().expect("mtime");
            let link = std::fs::read_link(&path)
                .map(|t| t.display().to_string())
                .unwrap_or_default();
            let key = path.strip_prefix(root).expect("prefix").display().to_string();
            out.insert(key, format!("{:?}|{}|{mtime:?}|{link}", meta.file_type(), meta.len()));
            if meta.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn explicit_home_variable_is_used_in_child_processes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a");
    make_home(&a);
    let a_text = a.to_str().expect("utf8");
    let check = doctor_check(dir.path(), &[("STACKSPIRIT_HOME", a_text)], "home-path").expect("home-path");
    assert!(check["detail"].as_str().expect("detail").contains(a_text), "{check}");
    assert!(doctor_check(dir.path(), &[("STACKSPIRIT_HOME", a_text)], "home-env").is_none());
}

#[test]
fn missing_explicit_home_is_an_error_and_never_falls_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    make_home(&dir.path().join(".stackspirit"));
    let missing = dir.path().join("does-not-exist");
    let output = run(
        dir.path(),
        &[("STACKSPIRIT_HOME", missing.to_str().expect("utf8"))],
        &["status"],
    );
    assert!(!output.status.success());
    let err = text(&output.stderr);
    assert!(
        err.contains("STACKSPIRIT_HOME") && err.contains("does-not-exist"),
        "{err}"
    );
    assert!(!missing.exists(), "reading must not create the path");
}

/// Starts a long-lived child and returns it so its pid is a live process.
fn live_process() -> std::process::Child {
    Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn sleep")
}

#[test]
fn move_refuses_while_the_supervisor_lock_is_live() {
    let dir = tempfile::tempdir().expect("tempdir");
    let old = dir.path().join(".stackspirit");
    make_home(&old);
    let mut sleeper = live_process();
    std::fs::write(old.join("supervisor.lock"), format!("{}\n", sleeper.id())).expect("lock");
    let target = dir.path().join("moved-home");
    let output = run(
        dir.path(),
        &[],
        &[
            "home",
            "migrate",
            "--move",
            "--to",
            target.to_str().expect("utf8"),
            "--yes",
        ],
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert!(!output.status.success());
    let err = text(&output.stderr);
    assert!(err.contains("supervisor.lock"), "{err}");
    assert!(!target.exists(), "a refused move leaves no destination");
    assert!(old.join("stackspirit.db").is_file());
    assert!(!is_symlink(&old));
}

#[test]
fn move_refuses_while_an_orchestrator_host_is_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let old = dir.path().join(".stackspirit");
    make_home(&old);
    let mut sleeper = live_process();
    let host = old.join("orchestrators").join("main");
    std::fs::create_dir_all(&host).expect("host dir");
    std::fs::write(
        host.join(stackspirit_core::surface::orchestrator::KEEPER_PID_FILE),
        format!("{}\n", sleeper.id()),
    )
    .expect("pid");
    let target = dir.path().join("moved-home");
    let output = run(
        dir.path(),
        &[],
        &[
            "home",
            "migrate",
            "--move",
            "--to",
            target.to_str().expect("utf8"),
            "--yes",
        ],
    );
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("orchestrator host"));
    assert!(!target.exists());
}

#[test]
fn move_dry_run_writes_nothing_and_prints_socket_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    make_home(&dir.path().join(".stackspirit"));
    let before = snapshot(dir.path());
    let target = dir.path().join("moved-home");
    let output = run(
        dir.path(),
        &[],
        &[
            "home",
            "migrate",
            "--move",
            "--to",
            target.to_str().expect("utf8"),
            "--dry-run",
        ],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    let out = text(&output.stdout);
    assert!(
        out.contains("STACKSPIRIT_TMUX_SOCKET=stackspirit-") && out.contains("STACKSPIRIT_TMUX_SOCKET=stackspirit-"),
        "{out}"
    );
    assert_eq!(
        snapshot(dir.path()),
        before,
        "dry run must not write anywhere under the home"
    );
}

#[test]
fn move_honours_the_global_home_flag_over_dollar_home() {
    let dir = tempfile::tempdir().expect("tempdir");
    let selected = dir.path().join("selected");
    make_home(&selected);
    let elsewhere = dir.path().join("elsewhere-home");
    std::fs::create_dir_all(&elsewhere).expect("elsewhere");
    let target = dir.path().join("moved");
    let output = run(
        &elsewhere,
        &[],
        &[
            "--home",
            selected.to_str().expect("utf8"),
            "home",
            "migrate",
            "--move",
            "--to",
            target.to_str().expect("utf8"),
            "--dry-run",
        ],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    let canonical = std::fs::canonicalize(&selected).expect("canonical");
    assert!(
        text(&output.stdout).contains(&canonical.display().to_string()),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn home_move_refuses_while_the_agent_socket_is_live() {
    let dir = tempfile::tempdir().expect("tempdir");
    make_home(&dir.path().join(".stackspirit"));
    std::fs::create_dir_all(dir.path().join(".stackspirit-agent")).expect("agent dir");
    let _listener = std::os::unix::net::UnixListener::bind(
        dir.path()
            .join(".stackspirit-agent")
            .join(stackspirit_agent::socket::AGENT_SOCKET_FILE),
    )
    .expect("bind agent socket");
    let target = dir.path().join("moved-home");
    let output = run(
        dir.path(),
        &[],
        &[
            "home",
            "migrate",
            "--move",
            "--to",
            target.to_str().expect("utf8"),
            "--dry-run",
        ],
    );
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert!(
        text(&output.stderr).contains("agent socket"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn move_copies_verifies_and_leaves_the_old_path_as_a_symlink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let old = dir.path().join(".stackspirit");
    make_home(&old);
    std::fs::create_dir_all(old.join("sessions/s1")).expect("session dir");
    std::fs::write(old.join("sessions/s1/log.jsonl"), "{}\n").expect("log");
    let db_bytes = std::fs::read(old.join("stackspirit.db")).expect("db");
    let new = dir.path().join("moved-home");
    let output = run(
        dir.path(),
        &[],
        &[
            "home",
            "migrate",
            "--move",
            "--to",
            new.to_str().expect("utf8"),
            "--yes",
        ],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    let out = text(&output.stdout);
    assert!(out.contains("STACKSPIRIT_TMUX_SOCKET=stackspirit-"), "{out}");
    assert!(!is_symlink(&new) && new.join("stackspirit.db").is_file());
    assert_eq!(
        std::fs::read(new.join("stackspirit.db")).expect("db"),
        db_bytes,
        "database is byte-identical"
    );
    assert_eq!(
        std::fs::read_to_string(new.join("sessions/s1/log.jsonl")).expect("log"),
        "{}\n"
    );
    assert!(is_symlink(&old), "the old path is a symlink to the new home");
    assert_eq!(
        std::fs::canonicalize(&old).expect("canonical"),
        std::fs::canonicalize(&new).expect("canonical")
    );
    let backup = PathBuf::from(format!("{}.premove", old.display()));
    assert!(
        backup.join("stackspirit.db").is_file(),
        "original kept for the owner to delete"
    );
    // The old path still resolves to the moved home.
    let check = doctor_check(dir.path(), &[], "home-path").expect("home-path");
    assert_eq!(check["status"], "ok", "{check}");
}

#[test]
fn doctor_reports_agent_and_control_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    make_home(&dir.path().join(".stackspirit"));
    std::fs::create_dir_all(dir.path().join(".stackspirit-agent")).expect("agent");
    std::fs::write(dir.path().join(".stackspirit-agent/agent.json"), "{}").expect("agent.json");
    let check = doctor_check(dir.path(), &[], "agent-state").expect("agent-state");
    assert_eq!(check["status"], "ok");
    assert!(check["detail"].as_str().expect("detail").contains("agent.json"));
    assert!(
        doctor_check(dir.path(), &[], "control-state").is_none(),
        "no control state here"
    );
}

#[test]
fn exported_child_environments_carry_the_variable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("state");
    for (export, name) in [
        (
            stackspirit_cli::ctx::export_home_env as fn(&mut Command, &Path),
            "STACKSPIRIT_HOME",
        ),
        (stackspirit_cli::ctx::export_agent_env, "STACKSPIRIT_AGENT_HOME"),
        (stackspirit_cli::ctx::export_control_env, "STACKSPIRIT_CONTROL_HOME"),
    ] {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("printf '%s' \"${name}\""))
            .env_remove(name);
        export(&mut command, &target);
        let output = command.output().expect("probe child");
        assert_eq!(text(&output.stdout), target.display().to_string(), "{name}");
    }
}
