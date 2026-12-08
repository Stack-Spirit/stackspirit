//! The `stackspirit` binary: StackSpirit branding, `STACKSPIRIT_HOME` and `stackspirit.toml`
//! discovery. Hermetic: temp dirs only.

use std::path::Path;
use std::process::{Command, Output};

fn run(bin: &str, home_env: &[(&str, &Path)], args: &[&str], cwd: &Path) -> Output {
    std::fs::create_dir_all(cwd.join(".tmux-private")).expect("private tmux dir");
    let mut command = Command::new(bin);
    command
        .args(args)
        .current_dir(cwd)
        .env_remove("STACKSPIRIT_HOME")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env("HOME", cwd)
        .env("TMUX_TMPDIR", cwd.join(".tmux-private"));
    for (key, value) in home_env {
        command.env(key, value);
    }
    command.output().expect("run binary")
}

fn git_repo(parent: &Path, name: &str) -> std::path::PathBuf {
    let repo = parent.join(name);
    std::fs::create_dir_all(repo.join(".git")).expect("fake git dir");
    repo
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn version_and_help_use_the_stackspirit_brand() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = env!("CARGO_BIN_EXE_stackspirit");
    let version = run(bin, &[], &["--version"], dir.path());
    assert!(version.status.success());
    assert!(stdout(&version).starts_with("stackspirit "), "{}", stdout(&version));
    let version = run(bin, &[], &["version"], dir.path());
    assert!(stdout(&version).starts_with("stackspirit "));
    let help = run(bin, &[], &["--help"], dir.path());
    assert!(stdout(&help).starts_with("StackSpirit: local-first supervisor for AI coding agents"));
    assert!(!stdout(&help).contains("Engine"), "{}", stdout(&help));
}

#[test]
fn flag_beats_stackspirit_home() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env_home = dir.path().join("env-home");
    let flag_home = dir.path().join("flag-home");
    for home in [&env_home, &flag_home] {
        std::fs::create_dir_all(home).expect("mkdir");
    }
    let bin = env!("CARGO_BIN_EXE_stackspirit");
    let env = [("STACKSPIRIT_HOME", env_home.as_path())];

    let repo = git_repo(dir.path(), "repo");
    let out = run(bin, &env, &["init", "--name", "demo"], &repo);
    assert!(out.status.success(), "{}", stderr(&out));
    let repo2 = git_repo(dir.path(), "repo2");
    let flag = flag_home.to_string_lossy().into_owned();
    let out = run(bin, &env, &["--home", &flag, "init", "--name", "demo2"], &repo2);
    assert!(out.status.success(), "{}", stderr(&out));

    let created_in = |home: &Path| home.join("stackspirit.db").exists();
    assert!(created_in(&env_home), "STACKSPIRIT_HOME should be used");
    assert!(created_in(&flag_home), "--home must beat the variable");
}

#[test]
fn init_writes_stackspirit_toml_and_the_project_is_discovered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("mkdir");
    let project = git_repo(dir.path(), "proj");
    let bin = env!("CARGO_BIN_EXE_stackspirit");
    let env = [("STACKSPIRIT_HOME", home.as_path())];
    let init = run(bin, &env, &["init", "--name", "demo"], &project);
    assert!(init.status.success(), "{}", stderr(&init));
    assert!(project.join("stackspirit.toml").is_file());

    let status = run(bin, &env, &["--json", "status"], &project);
    assert!(status.status.success(), "{}", stderr(&status));
    let again = run(bin, &env, &["init", "--name", "demo", "--force"], &project);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(project.join("stackspirit.toml").is_file());
}

#[test]
fn home_not_initialised_error_names_the_binary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing-home");
    let missing_arg = missing.to_string_lossy().into_owned();
    let bin = env!("CARGO_BIN_EXE_stackspirit");
    let out = run(bin, &[], &["--home", &missing_arg, "node", "enroll", "mac"], dir.path());
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let text = stderr(&out);
    assert!(
        text.contains("stackspirit home is not initialised; run `stackspirit init`"),
        "{text}"
    );
}

#[test]
fn node_enroll_command_names_the_binary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = env!("CARGO_BIN_EXE_stackspirit");
    let repo = git_repo(dir.path(), "repo");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("mkdir");
    let env = [("STACKSPIRIT_HOME", home.as_path())];
    let init = run(bin, &env, &["init", "--name", "demo"], &repo);
    assert!(init.status.success(), "{}", stderr(&init));
    let out = run(bin, &env, &["--json", "node", "enroll", "mac"], &repo);
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("enroll json");
    let command = value["command"].as_str().expect("command");
    assert!(command.starts_with("stackspirit agent enroll --target"), "{command}");
}

#[test]
fn error_prefix_is_stackspirit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let args = ["terminal", "info", "01ZZZZZZZZZZZZZZZZZZZZZZZZ"];
    let out = run(
        env!("CARGO_BIN_EXE_stackspirit"),
        &[("STACKSPIRIT_HOME", &home)],
        &args,
        dir.path(),
    );
    assert!(stderr(&out).starts_with("stackspirit: "), "{}", stderr(&out));
}
