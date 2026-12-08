//! Integration tests for `stackspirit setup plan|home|control` and `scripts/install.sh`.
//!
//! Every setup test runs the real binary in a temporary local home and control home. `ssh`
//! is a fake script on `PATH` that executes the remote argv in a temporary remote home with
//! fake `stackspirit`, `sudo`, `systemctl`, `loginctl` and user tools. Nothing here touches the real
//! `~/.stackspirit`, the default tmux server, the network (the installer test uses loopback only)
//! or a real harness.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use serde_json::Value;
use tempfile::TempDir;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A local machine, a fake remote home and the fake tool directory.
struct Machine {
    local: TempDir,
    control: TempDir,
    remote: TempDir,
    bin: TempDir,
    remote_bin: TempDir,
    log: PathBuf,
    tools_log: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let local = tempfile::tempdir().expect("temp local home");
        let control = tempfile::tempdir().expect("temp control home");
        let remote = tempfile::tempdir().expect("temp remote home");
        let bin = tempfile::tempdir().expect("temp fake bin");
        let remote_bin = tempfile::tempdir().expect("temp remote bin");
        std::fs::create_dir_all(local.path().join("tmux")).expect("private tmux dir");
        let log = bin.path().join("ssh.log");
        let tools_log = bin.path().join("tools.log");
        Self {
            local,
            control,
            remote,
            bin,
            remote_bin,
            log,
            tools_log,
        }
    }

    /// Writes a fake `ssh` that runs the remote command in the temporary remote home.
    fn write_ssh(&self) {
        let script = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_SSH_LOG"
last=""
for arg in "$@"; do last="$arg"; done
HOME="$FAKE_REMOTE_HOME"
STACKSPIRIT_HOME="$FAKE_REMOTE_HOME/.stackspirit"
STACKSPIRIT_VAULT_HOME="$FAKE_REMOTE_HOME/stackspirit-vault"
STACKSPIRIT_VAULT_HELPER="$FAKE_REMOTE_HOME/stackspirit-vault/helper"
PATH="$FAKE_REMOTE_BIN:$PATH"
export HOME STACKSPIRIT_HOME STACKSPIRIT_VAULT_HOME STACKSPIRIT_VAULT_HELPER PATH
exec sh -c "$last"
"#;
        write_exec(&self.bin.path().join("ssh"), script);
    }

    /// Writes a fake `ssh` that runs each remote command from a directory the
    /// process cannot search. This is the `cd .` EACCES a target user gets when
    /// sudo inherits a 0700 login home owned by another user. A mode-000
    /// directory gives the same failure without needing another uid; if the
    /// running user can still search it (root), the fake ssh refuses to run
    /// instead of silently weakening the regression.
    fn write_ssh_from_an_unsearchable_cwd(&self) {
        let script = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_SSH_LOG"
last=""
for arg in "$@"; do last="$arg"; done
locked=$(mktemp -d "$FAKE_REMOTE_HOME/.unsearchable.XXXXXX")
cd "$locked"
chmod 000 "$locked"
if (cd .) 2>/dev/null; then
  printf 'fake ssh: the locked cwd is still searchable (running as root?); cannot reproduce the cd . EACCES\n' >&2
  chmod 700 "$locked"
  exit 99
fi
HOME="$FAKE_REMOTE_HOME"
STACKSPIRIT_HOME="$FAKE_REMOTE_HOME/.stackspirit"
STACKSPIRIT_VAULT_HOME="$FAKE_REMOTE_HOME/stackspirit-vault"
STACKSPIRIT_VAULT_HELPER="$FAKE_REMOTE_HOME/stackspirit-vault/helper"
PATH="$FAKE_REMOTE_BIN:$PATH"
export HOME STACKSPIRIT_HOME STACKSPIRIT_VAULT_HOME STACKSPIRIT_VAULT_HELPER PATH
sh -c "$last"
status=$?
chmod 700 "$locked"
exit "$status"
"#;
        write_exec(&self.bin.path().join("ssh"), script);
    }

    /// Installs the fake remote tools. `sudo_mode` is `passwordless` or `password`.
    fn write_tools(&self, _sudo_mode: &str) {
        let log = &self.tools_log;
        let state = self.bin.path().join("systemctl-enabled");
        let active = self.bin.path().join("systemctl-active");
        let user_state = self.bin.path().join("user-created");
        let useradd_log = self.bin.path().join("useradd.log");
        let sudo_log = self.bin.path().join("sudo.log");
        let sudo = r#"#!/bin/sh
printf '%s\n' "$*" >> SUDO_LOG
if [ "${1:-}" = "-n" ]; then
  if [ "${FAKE_SUDO_MODE:-passwordless}" = "passwordless" ]; then exit 0; else exit 1; fi
fi
if [ "${1:-}" = "-u" ]; then shift 2; fi
if [ "${1:-}" = "-H" ]; then shift; fi
if [ "${1:-}" = "env" ]; then
  shift
  while [ "$#" -gt 0 ]; do
    case "$1" in
      *=*) shift ;;
      *) break ;;
    esac
  done
fi
exec "$@"
"#
        .replace("SUDO_LOG", &shell_path(&sudo_log));
        write_exec(&self.remote_bin.path().join("sudo"), &sudo);
        let systemctl = r#"#!/bin/sh
printf 'systemctl %s\n' "$*" >> TOOLS_LOG
case "${1:-} ${2:-}" in
  '--user is-enabled') [ -f SYSTEMCTL_STATE ] && exit 0 || exit 1 ;;
  '--user is-active') [ -f SYSTEMCTL_ACTIVE ] && exit 0 || exit 3 ;;
  '--user enable')
    touch SYSTEMCTL_STATE
    case " $* " in *" --now "*) touch SYSTEMCTL_ACTIVE ;; esac
    exit 0
    ;;
  '--user start') touch SYSTEMCTL_ACTIVE; exit 0 ;;
  '--user stop') rm -f SYSTEMCTL_ACTIVE; exit 0 ;;
  *) exit 0 ;;
esac
"#
        .replace("TOOLS_LOG", &shell_path(log))
        .replace("SYSTEMCTL_STATE", &shell_path(&state))
        .replace("SYSTEMCTL_ACTIVE", &shell_path(&active));
        write_exec(&self.remote_bin.path().join("systemctl"), &systemctl);
        write_exec(
            &self.remote_bin.path().join("loginctl"),
            &format!(
                "#!/bin/sh\nprintf 'loginctl %s\\n' \"$*\" >> {log}\nexit 0\n",
                log = shell_path(log)
            ),
        );
        let useradd = r#"#!/bin/sh
printf '%s\n' "$*" >> USERADD_LOG
touch USER_STATE
exit 0
"#
        .replace("USERADD_LOG", &shell_path(&useradd_log))
        .replace("USER_STATE", &shell_path(&user_state));
        write_exec(&self.remote_bin.path().join("useradd"), &useradd);
        let id = r#"#!/bin/sh
if [ "${1:-}" = "-un" ] && [ "${FAKE_LOGIN_USER:-}" = "root" ]; then
  printf 'root\n'
  exit 0
fi
if [ "${1:-}" = "-u" ] && [ "${2:-}" = "stackspirit" ]; then
  [ -f USER_STATE ] && { printf '1001\n'; exit 0; } || exit 1
fi
exec /usr/bin/id "$@"
"#
        .replace("USER_STATE", &shell_path(&user_state));
        write_exec(&self.remote_bin.path().join("id"), &id);
        let getent = r#"#!/bin/sh
if [ "${1:-}" = "passwd" ] && [ "${2:-}" = "stackspirit" ] && [ -f USER_STATE ]; then
  printf 'stackspirit:x:1001:1001::%s:/bin/bash\n' "${FAKE_STACKSPIRIT_HOME:-$FAKE_REMOTE_HOME}"
  exit 0
fi
exit 2
"#
        .replace("USER_STATE", &shell_path(&user_state));
        write_exec(&self.remote_bin.path().join("getent"), &getent);
        write_exec(
            &self.remote_bin.path().join("hostname"),
            "#!/bin/sh\nprintf 'fresh-vps\\n'\n",
        );
        write_exec(
            &self.remote_bin.path().join("uname"),
            "#!/bin/sh\ncase \"${1:-}\" in\n  -s) printf 'Linux\\n' ;;\n  -m) printf 'x86_64\\n' ;;\n  *) printf 'Linux\\n' ;;\nesac\n",
        );
        write_exec(
            &self.remote_bin.path().join("df"),
            "#!/bin/sh\nprintf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n'\nprintf '/dev/fake 100000000 1000 99999000 1%% /\\n'\n",
        );
    }

    /// Sets the fake systemd enabled/active state for the user unit.
    fn write_service_state(&self, enabled: bool, active: bool) {
        for (path, present) in [
            (self.bin.path().join("systemctl-enabled"), enabled),
            (self.bin.path().join("systemctl-active"), active),
        ] {
            if present {
                std::fs::write(&path, b"").expect("write service state");
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// Writes the snapshot document the control phase fetches from the home.
    fn write_remote_snapshot(&self, root: &Path) {
        std::fs::create_dir_all(root).expect("snapshot root");
        let snapshot = test_snapshot();
        std::fs::write(
            root.join("snapshot.json"),
            serde_json::to_vec_pretty(&snapshot).expect("snapshot json"),
        )
        .expect("remote snapshot");
    }

    /// Creates the vault layout the fake `stackspirit-vault` helper probes.
    fn write_vault_ready(&self) {
        let vault = self.remote.path().join("stackspirit-vault");
        std::fs::create_dir_all(&vault).expect("vault dir");
        write_exec(&vault.join("helper"), "#!/bin/sh\nexit 0\n");
    }

    /// Installs a fake `stackspirit` wrapper in the remote PATH and at the install prefix.
    fn write_remote_stackspirit(&self) {
        let real = stackspirit_binary();
        let body = format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = \"--version\" ]; then printf 'stackspirit {VERSION}\\n'; exit 0; fi\n\
             exec {real} \"$@\"\n",
            real = shell_path(Path::new(&real))
        );
        write_exec(&self.remote_bin.path().join("stackspirit"), &body);
        let prefix = self.remote.path().join(".local/bin");
        std::fs::create_dir_all(&prefix).expect("install prefix");
        write_exec(&prefix.join("stackspirit"), &body);
    }

    /// Writes a fake `stackspirit` only on the remote PATH, not in the per-user prefix.
    fn write_path_stackspirit(&self) {
        let real = stackspirit_binary();
        let body = format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = \"--version\" ]; then printf 'stackspirit {VERSION}\\n'; exit 0; fi\n\
             exec {real} \"$@\"\n",
            real = shell_path(Path::new(&real))
        );
        write_exec(&self.remote_bin.path().join("stackspirit"), &body);
    }

    /// Writes the fake `stackspirit` into `home/.local/bin`.
    fn write_prefix_stackspirit(&self, home: &Path) {
        let real = stackspirit_binary();
        let body = format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = \"--version\" ]; then printf 'stackspirit {VERSION}\\n'; exit 0; fi\n\
             exec {real} \"$@\"\n",
            real = shell_path(Path::new(&real))
        );
        let prefix = home.join(".local/bin");
        std::fs::create_dir_all(&prefix).expect("install prefix");
        write_exec(&prefix.join("stackspirit"), &body);
    }

    /// Writes a fake `curl` that emits an installer for the fake `stackspirit` prefix.
    /// Like the released installer it starts with `set -eu`, so a failed `cd .`
    /// aborts and the setup test depends on actually starting from a searchable
    /// directory, not only on the command log.
    fn write_fake_curl(&self) {
        let real = stackspirit_binary();
        let wrapper = format!(
            "#!/bin/sh\nif [ \"${{1:-}}\" = \"--version\" ]; then printf 'stackspirit {VERSION}\\n'; exit 0; fi\nexec {} \"$@\"\n",
            shell_path(Path::new(&real))
        );
        let installer = format!(
            "set -eu\ncd .\nmkdir -p \"$HOME/.local/bin\"\ncat > \"$HOME/.local/bin/stackspirit\" <<'STACKSPIRIT_SETUP_EOF'\n{wrapper}STACKSPIRIT_SETUP_EOF\nchmod 0755 \"$HOME/.local/bin/stackspirit\"\n"
        );
        let curl = format!("#!/bin/sh\ncat <<'STACKSPIRIT_CURL_EOF'\n{installer}STACKSPIRIT_CURL_EOF\n");
        write_exec(&self.remote_bin.path().join("curl"), &curl);
    }

    /// Adds a fake harness binary to the remote PATH.
    fn write_harness(&self, binary: &str) {
        write_exec(&self.remote_bin.path().join(binary), "#!/bin/sh\nexit 0\n");
    }

    /// Writes a credential file for a known harness in the login home.
    fn write_login(&self, harness: &str) {
        match harness {
            "opencode" => {
                let path = self.remote.path().join(".local/share/opencode");
                std::fs::create_dir_all(&path).expect("opencode auth dir");
                std::fs::write(path.join("auth.json"), "{\"token\":\"fixture\"}\n").expect("opencode auth");
            }
            "claude-code" => {
                let path = self.remote.path().join(".claude");
                std::fs::create_dir_all(&path).expect("claude dir");
                std::fs::write(path.join(".credentials.json"), "{\"token\":\"fixture\"}\n")
                    .expect("claude credentials");
            }
            other => panic!("unknown harness {other}"),
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(stackspirit_binary());
        command
            .current_dir(self.local.path())
            .env("HOME", self.local.path())
            .env("STACKSPIRIT_CONTROL_HOME", self.control.path())
            .env_remove("STACKSPIRIT_HOME")
            .env("TMUX_TMPDIR", self.local.path().join("tmux"))
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("NO_COLOR")
            .env("FAKE_SSH_LOG", &self.log)
            .env("FAKE_REMOTE_HOME", self.remote.path())
            .env("FAKE_REMOTE_BIN", self.remote_bin.path())
            .env("FAKE_SUDO_MODE", "passwordless")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.bin.path().display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            );
        command
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.command().args(args).output().expect("run stackspirit")
    }

    fn run_with_sudo(&self, mode: &str, args: &[&str]) -> std::process::Output {
        self.command()
            .env("FAKE_SUDO_MODE", mode)
            .args(args)
            .output()
            .expect("run stackspirit")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn tools_log(&self) -> String {
        std::fs::read_to_string(&self.tools_log).unwrap_or_default()
    }

    fn useradd_log(&self) -> String {
        std::fs::read_to_string(self.bin.path().join("useradd.log")).unwrap_or_default()
    }

    /// Returns every path and byte under the fake remote tree.
    fn remote_snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        collect(self.remote.path(), &mut files);
        files
    }
}

/// Returns the `stackspirit` binary Cargo built for this package.
///
/// Integration tests get `CARGO_BIN_EXE_stackspirit`. The file is also included as a library
/// unit-test module, where Cargo does not set it and the test executable can sit in a
/// build-script directory (`target/debug/build/stackspirit-cli/<hash>/out`), so the target
/// directory comes from the manifest first and every candidate is checked before use.
fn stackspirit_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_stackspirit").map(PathBuf::from) {
        if path.is_file() {
            return path;
        }
    }
    let target = stackspirit_target_dir();
    let name = stackspirit_exe_name();
    let mut candidates: Vec<PathBuf> = ["debug", "release"]
        .iter()
        .map(|profile| target.join(profile).join(&name))
        .collect();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent().and_then(Path::parent) {
            candidates.push(dir.join(&name));
        }
    }
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return found.clone();
    }
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        // `cargo test --lib` does not rebuild the binary the test runs. Build it once so
        // the tests always exercise the code compiled from this checkout.
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let _ = Command::new(cargo)
            .args(["build", "--bin", "stackspirit"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status();
    });
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return found.clone();
    }
    panic!(
        "stackspirit binary not found at {}; run `cargo build --bin stackspirit` first",
        candidates[0].display()
    );
}

/// The target directory Cargo used for this checkout.
fn stackspirit_target_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            if dir.is_absolute() { dir } else { manifest.join(dir) }
        }
        None => manifest.join("target"),
    }
}

/// The host binary name.
fn stackspirit_exe_name() -> String {
    format!("stackspirit{}", std::env::consts::EXE_SUFFIX)
}

/// Writes an executable script.
fn write_exec(path: &Path, body: &str) {
    std::fs::write(path, body).expect("write fake tool");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod fake tool");
}

/// Reads a directory tree into a map, ignoring the fake tool directory.
fn collect(root: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else if let Ok(bytes) = std::fs::read(&path) {
            files.insert(path.strip_prefix(root).unwrap_or(&path).to_path_buf(), bytes);
        }
    }
}

/// Quotes a path for a POSIX shell script.
fn shell_path(path: &Path) -> String {
    let text = path.display().to_string().replace('\'', "'\\''");
    format!("'{text}'")
}

/// Parses one JSON document from stdout.
fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not JSON ({error}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// Returns a phase by id.
fn phase<'a>(plan: &'a Value, id: &str) -> &'a Value {
    plan["phases"]
        .as_array()
        .expect("phases array")
        .iter()
        .find(|phase| phase["id"] == id)
        .unwrap_or_else(|| panic!("missing phase {id}: {plan}"))
}

/// Returns the minimal valid snapshot a real home writes for the control cache.
fn test_snapshot() -> stackspirit_protocol::Snapshot {
    let now = stackspirit_protocol::Timestamp::now();
    stackspirit_protocol::Snapshot {
        schema: stackspirit_protocol::SNAPSHOT_FORMAT.to_owned(),
        version: stackspirit_protocol::SNAPSHOT_VERSION,
        sequence: 1,
        generated_at: now,
        home: stackspirit_protocol::NodeName::parse("fresh-vps").expect("home name"),
        supervisor: stackspirit_protocol::SupervisorSnapshot {
            running: true,
            last_tick: Some(now),
            tick_secs: 60,
            ..stackspirit_protocol::SupervisorSnapshot::default()
        },
        projects: Vec::new(),
        capacity: stackspirit_protocol::CapacitySnapshot::default(),
        limits: Vec::new(),
        inbox: Vec::new(),
        sessions: Vec::new(),
        orchestrators: Vec::new(),
    }
}

#[test]
fn setup_plan_lists_every_phase_command_and_file() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_remote_stackspirit();

    let output = machine.run(&[
        "--json",
        "setup",
        "plan",
        "--target",
        "fake.example",
        "--repository",
        "/srv/app",
        "--harness",
        "opencode",
        "--provider",
        "deepseek",
        "--secret",
        "DEEPSEEK_API_KEY",
    ]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan = json(&output);
    assert_eq!(plan["target"], "fake.example");
    assert_eq!(plan["version"], VERSION);
    let ids: Vec<&str> = plan["phases"]
        .as_array()
        .expect("phases")
        .iter()
        .map(|phase| phase["id"].as_str().expect("phase id"))
        .collect();
    assert_eq!(
        ids,
        [
            "preflight",
            "user",
            "install",
            "home",
            "service",
            "vault",
            "projects",
            "brain",
            "tunnels"
        ]
    );
    for id in &ids {
        let phase = phase(&plan, id);
        assert!(phase["commands"].is_array(), "{id} commands");
        assert!(phase["files"].is_array(), "{id} files");
        assert!(phase["requires"].is_array(), "{id} requires");
        assert_eq!(phase["idempotent"], true, "{id} must be idempotent");
    }
    let requires = |id: &str| {
        phase(&plan, id)["requires"]
            .as_array()
            .expect("requires")
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<Vec<_>>()
    };
    let preflight_requires = requires("preflight");
    assert!(preflight_requires.contains(&"login:opencode"), "{preflight_requires:?}");
    assert!(
        preflight_requires.contains(&"provider:deepseek"),
        "{preflight_requires:?}"
    );
    let service_requires = requires("service");
    assert!(service_requires.contains(&"sudo"), "{service_requires:?}");
    let vault_requires = requires("vault");
    assert!(
        vault_requires.contains(&"secret:DEEPSEEK_API_KEY"),
        "{vault_requires:?}"
    );
    assert!(
        requires("projects")
            .iter()
            .any(|requirement| requirement.starts_with("owner-answer:")),
        "the projects phase must name its owner answer"
    );

    let install = phase(&plan, "install");
    let install_text = install["commands"].to_string();
    assert!(install_text.contains("--download"), "{install_text}");
    assert!(install_text.contains(VERSION), "{install_text}");
    assert!(
        install_text.contains("--no-service --no-cron --no-watchdog"),
        "the plan must print the installer flags the executor uses: {install_text}"
    );
    let home = phase(&plan, "home");
    assert!(
        home["files"].as_array().expect("home files").iter().any(|file| file
            .as_str()
            .unwrap_or_default()
            .ends_with(".stackspirit/stackspirit.db")),
        "{home}"
    );
    for wanted in [".stackspirit/config.toml", ".stackspirit/stackspirit.toml"] {
        assert!(
            home["files"]
                .as_array()
                .expect("home files")
                .iter()
                .any(|file| file.as_str().unwrap_or_default().ends_with(wanted)),
            "the plan must list the readable home config {wanted}: {home}"
        );
    }
    assert!(
        !home["files"].to_string().contains("stackspirit-control/setup.json"),
        "the local setup record is not a remote home file: {home}"
    );
    let vault = phase(&plan, "vault");
    let vault_files = vault["files"].as_array().expect("vault files");
    for wanted in [
        "secrets/mode",
        "/etc/sudoers.d/stackspirit-vault",
        "/usr/local/lib/stackspirit/__vault-admin",
        "/home/stackspirit-vault",
    ] {
        assert!(
            vault_files
                .iter()
                .any(|file| file.as_str().unwrap_or_default().contains(wanted)),
            "vault files miss {wanted}: {vault}"
        );
    }
    let projects = phase(&plan, "projects");
    assert!(projects["commands"].to_string().contains("/srv/app"), "{projects}");
    assert!(
        plan["handoffs"]
            .as_array()
            .expect("handoffs")
            .iter()
            .any(|handoff| handoff["kind"] == "secret"
                && handoff["prompt"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("DEEPSEEK_API_KEY")),
        "{plan}"
    );
    assert!(
        !output.stdout.windows(6).any(|window| window == b"sk-"),
        "the plan must never contain a value"
    );
}

#[test]
fn setup_plan_basic_mode_does_not_claim_a_mode_file() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let plan = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "plan",
            "--target",
            "fake.example",
            "--secret",
            "DEEPSEEK_API_KEY",
        ],
    );
    assert!(
        plan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let basic = phase(&plan, "vault");
    let basic_files = basic["files"]
        .as_array()
        .expect("vault files")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    assert!(
        basic_files.iter().any(|file| file.ends_with("secrets/<NAME>")),
        "basic mode must list the secret files the owner saves: {basic}"
    );
    assert!(
        !basic_files.iter().any(|file| file.contains("secrets/mode")),
        "basic mode writes no mode marker; the plan must not list one: {basic}"
    );

    let vault_plan = machine.run_with_sudo("passwordless", &["--json", "setup", "plan", "--target", "fake.example"]);
    assert!(
        vault_plan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&vault_plan.stderr)
    );
    let vault_plan = json(&vault_plan);
    let vault = phase(&vault_plan, "vault");
    let vault_files = vault["files"]
        .as_array()
        .expect("vault files")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    for wanted in [
        "secrets/mode",
        "/home/stackspirit-vault",
        "/usr/local/lib/stackspirit/__vault-admin",
        "/etc/sudoers.d/stackspirit-vault",
    ] {
        assert!(
            vault_files.iter().any(|file| file.contains(wanted)),
            "vault mode must still list {wanted}: {vault}"
        );
    }

    // The plan and the home run agree: basic mode leaves no marker file, so an absent
    // `secrets/mode` is the basic-mode signal.
    let home = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        home.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&home.stdout),
        String::from_utf8_lossy(&home.stderr)
    );
    let outcome = json(&home);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert!(
        !machine.remote.path().join(".stackspirit/secrets/mode").exists(),
        "a basic-mode home run must not write a mode marker"
    );
}

#[test]
fn setup_rejects_an_ssh_target_that_looks_like_an_option() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let output = machine.run(&["--json", "setup", "plan", "--target=-oProxyCommand=bad"]);
    assert!(!output.status.success(), "an option-shaped target must be refused");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("must not start with '-'"), "unexpected error: {text}");
    assert!(
        machine.log().is_empty(),
        "the target must be validated before ssh runs: {}",
        machine.log()
    );
}

#[test]
fn setup_plan_changes_nothing() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_remote_stackspirit();
    let before = machine.remote_snapshot();

    let output = machine.run(&["setup", "plan", "--target", "fake.example"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for title in [
        "preflight",
        "user",
        "install",
        "home",
        "service",
        "vault",
        "projects",
        "brain",
        "tunnels",
    ] {
        assert!(stdout.contains(title), "text plan misses {title}: {stdout}");
    }
    assert_eq!(machine.remote_snapshot(), before, "the plan must not change the home");
    let log = machine.log();
    assert!(!log.contains("useradd"), "plan must not create a user: {log}");
    assert!(!log.contains("curl -fsSL"), "plan must not install: {log}");
    assert!(!log.contains("project add"), "plan must not register a project: {log}");
    assert!(
        !machine.control.path().join("control.json").exists(),
        "the plan must not configure the control machine"
    );
}

#[test]
fn setup_plan_json_is_stable() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_remote_stackspirit();

    let first = machine.run(&["--json", "setup", "plan", "--target", "fake.example"]);
    let second = machine.run(&["--json", "setup", "plan", "--target", "fake.example"]);
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    assert!(second.status.success(), "{}", String::from_utf8_lossy(&second.stderr));
    assert_eq!(json(&first), json(&second), "the plan must be deterministic");
}

#[test]
fn setup_home_is_idempotent() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let first = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let outcome = json(&first);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert!(
        machine.remote.path().join(".stackspirit/stackspirit.db").is_file(),
        "the global database must exist"
    );
    assert!(
        machine
            .remote
            .path()
            .join(".config/systemd/user/stackspirit.service")
            .is_file(),
        "the user unit must exist"
    );
    let changed = outcome["changed"].as_array().expect("changed").len();
    assert!(changed > 0, "the first run must report changes: {outcome}");

    let second = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let outcome = json(&second);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert_eq!(
        outcome["changed"].as_array().expect("changed"),
        &Vec::<Value>::new(),
        "a second run must not redo finished work: {outcome}"
    );
}

#[test]
fn setup_home_starts_an_enabled_but_inactive_unit() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    machine.write_service_state(true, false);

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    let log = machine.tools_log();
    let active = log
        .find("systemctl --user is-active stackspirit.service")
        .unwrap_or_else(|| panic!("missing is-active call: {log}"));
    let started = log
        .find("systemctl --user enable --now stackspirit.service")
        .unwrap_or_else(|| panic!("an enabled but inactive unit must be started: {log}"));
    assert!(active < started, "check activity before starting: {log}");
    let check = outcome["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "service.enabled")
        .expect("service.enabled check");
    assert!(
        check["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("started stackspirit.service"),
        "{check}"
    );
    assert!(
        outcome["changed"]
            .as_array()
            .expect("changed")
            .iter()
            .any(|path| path == "systemd:stackspirit.service"),
        "{outcome}"
    );
}

#[test]
fn setup_home_creates_the_stackspirit_user_when_sudo_is_passwordless() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_remote_stackspirit();
    machine.write_vault_ready();

    let output = machine.run_with_sudo(
        "passwordless",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert!(
        !machine.useradd_log().is_empty(),
        "the sudo path must create the stackspirit user"
    );
    let log = machine.log();
    assert!(
        log.contains("'sudo' '-u' 'stackspirit'"),
        "commands must switch to stackspirit: {log}"
    );
    assert!(
        machine.remote.path().join(".stackspirit/stackspirit.db").is_file(),
        "the home database must exist"
    );
    assert!(
        machine
            .remote
            .path()
            .join(".config/systemd/user/stackspirit.service")
            .is_file(),
        "the user unit must exist"
    );
    let checks = outcome["checks"].as_array().expect("checks");
    assert!(
        checks
            .iter()
            .any(|check| check["name"] == "user.mode"
                && check["detail"].as_str().unwrap_or_default().contains("created")),
        "{outcome}"
    );
}

#[test]
fn setup_home_no_sudo_path() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    let checks = outcome["checks"].as_array().expect("checks");
    let user = checks
        .iter()
        .find(|check| check["name"] == "user.mode")
        .expect("user.mode check");
    assert!(
        user["detail"].as_str().unwrap_or_default().contains("no-sudo mode"),
        "{user}"
    );
    let vault = checks
        .iter()
        .find(|check| check["name"] == "vault.mode")
        .expect("vault.mode check");
    assert!(
        vault["detail"].as_str().unwrap_or_default().contains("basic mode"),
        "{vault}"
    );
    assert!(
        machine.useradd_log().is_empty(),
        "the no-sudo path must not create a user: {}",
        machine.useradd_log()
    );
    assert!(
        !machine.tools_log().contains("sudo -u"),
        "the no-sudo path must not switch users: {}",
        machine.tools_log()
    );
}

#[test]
fn setup_home_stops_at_handoff_with_exit_5() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let before = machine.remote_snapshot();

    let output = machine.run_with_sudo(
        "password",
        &["--json", "setup", "home", "--target", "fake.example", "--apply"],
    );
    assert_eq!(
        output.status.code(),
        Some(5),
        "missing --yes must stop with exit 5; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "handoff");
    assert_eq!(outcome["handoff"]["kind"], "approval");
    assert_eq!(outcome["changed"].as_array().expect("changed").len(), 0);
    assert_eq!(
        machine.remote_snapshot(),
        before,
        "a missing --yes must not change the home"
    );

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
            "--secret",
            "DEEPSEEK_API_KEY",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(5),
        "a missing secret must stop with exit 5; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "handoff");
    assert_eq!(outcome["phase"], "vault", "{outcome}");
    assert_eq!(outcome["handoff"]["kind"], "secret");
    assert!(
        outcome["handoff"]["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains("DEEPSEEK_API_KEY"),
        "{outcome}"
    );
    assert!(
        !outcome.to_string().contains("sk-"),
        "a hand-off must never contain a value"
    );
}

#[test]
fn setup_home_registers_projects_and_is_idempotent() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let repo = machine.remote.path().join("projects/app");
    std::fs::create_dir_all(&repo).expect("repo dir");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .expect("git init")
            .success()
    );
    let mut config = stackspirit_protocol::StackspiritConfig::with_defaults_for_tests();
    config.project.name = stackspirit_protocol::ProjectName::parse("app").expect("project name");
    config.project.path = Some(repo.display().to_string());
    config.project.push = false;
    std::fs::write(
        repo.join("stackspirit.toml"),
        toml::to_string_pretty(&config).expect("config toml"),
    )
    .expect("stackspirit.toml");

    let args = [
        "--json",
        "setup",
        "home",
        "--target",
        "fake.example",
        "--repository",
        repo.to_str().expect("repo path"),
        "--apply",
        "--yes",
    ];
    let first = machine.run_with_sudo("password", &args);
    assert!(
        first.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let outcome = json(&first);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert!(
        machine
            .remote
            .path()
            .join(".stackspirit/projects/app/project.db")
            .is_file(),
        "the project database must exist"
    );
    assert!(
        outcome["changed"]
            .as_array()
            .expect("changed")
            .iter()
            .any(|path| path.as_str().unwrap_or_default() == repo.to_str().unwrap()),
        "{outcome}"
    );

    let second = machine.run_with_sudo("password", &args);
    assert!(
        second.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    let outcome = json(&second);
    assert_eq!(
        outcome["changed"].as_array().expect("changed"),
        &Vec::<Value>::new(),
        "a project re-add must not report a change: {outcome}"
    );
}

#[test]
fn setup_home_registers_a_path_with_spaces_and_shell_metacharacters() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let repo = machine.remote.path().join("projects/my app; touch pwned; true");
    std::fs::create_dir_all(&repo).expect("repo dir");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .expect("git init")
            .success()
    );
    let mut config = stackspirit_protocol::StackspiritConfig::with_defaults_for_tests();
    config.project.name = stackspirit_protocol::ProjectName::parse("app").expect("project name");
    config.project.path = Some(repo.display().to_string());
    config.project.push = false;
    std::fs::write(
        repo.join("stackspirit.toml"),
        toml::to_string_pretty(&config).expect("config toml"),
    )
    .expect("stackspirit.toml");

    let args = [
        "--json",
        "setup",
        "home",
        "--target",
        "fake.example",
        "--repository",
        repo.to_str().expect("repo path"),
        "--apply",
        "--yes",
    ];
    let plan = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "plan",
            "--target",
            "fake.example",
            "--repository",
            repo.to_str().expect("repo path"),
        ],
    );
    assert!(
        plan.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&plan.stdout),
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let commands = phase(&plan, "projects")["commands"]
        .as_array()
        .expect("project commands");
    assert!(
        commands.iter().any(|command| {
            command[0].as_str() == Some("test")
                && command[1].as_str() == Some("-d")
                && command[2].as_str() == repo.to_str()
        }),
        "the plan must pass the directory as one argv element: {commands:?}"
    );
    assert!(
        commands.iter().any(|command| {
            command[0].as_str() == Some("test")
                && command[1].as_str() == Some("-f")
                && command[2].as_str() == Some(format!("{}/stackspirit.toml", repo.display()).as_str())
        }),
        "the plan must pass the manifest as one argv element: {commands:?}"
    );
    assert!(
        !serde_json::to_string(commands)
            .expect("commands json")
            .contains("\"sh\""),
        "the plan must not put a project path through a shell: {commands:?}"
    );

    let output = machine.run_with_sudo("password", &args);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    assert!(
        !machine.remote.path().join("pwned").exists(),
        "a project path must never execute a shell fragment"
    );
    assert!(
        machine
            .remote
            .path()
            .join(".stackspirit/projects/app/project.db")
            .is_file(),
        "the repository with a space must be registered"
    );
    assert!(
        outcome["changed"]
            .as_array()
            .expect("changed")
            .iter()
            .any(|path| path.as_str().unwrap_or_default() == repo.to_str().unwrap()),
        "{outcome}"
    );
}

#[test]
fn setup_home_registers_a_repository_with_only_stackspirit_toml() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let repo = machine.remote.path().join("projects/newname");
    std::fs::create_dir_all(&repo).expect("repo dir");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .expect("git init")
            .success()
    );
    let mut config = stackspirit_protocol::StackspiritConfig::with_defaults_for_tests();
    config.project.name = stackspirit_protocol::ProjectName::parse("newname").expect("project name");
    config.project.path = Some(repo.display().to_string());
    config.project.push = false;
    std::fs::write(
        repo.join("stackspirit.toml"),
        toml::to_string_pretty(&config).expect("config toml"),
    )
    .expect("stackspirit.toml");
    let repo_arg = repo.to_str().expect("repo path");

    let plan = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "plan",
            "--target",
            "fake.example",
            "--repository",
            repo_arg,
        ],
    );
    assert!(plan.status.success(), "{}", String::from_utf8_lossy(&plan.stderr));
    assert!(
        serde_json::to_string(&json(&plan))
            .expect("plan json")
            .contains(&format!("{repo_arg}/stackspirit.toml")),
        "the plan must look for stackspirit.toml"
    );

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--repository",
            repo_arg,
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(json(&output)["status"], "ok");
    assert!(
        machine
            .remote
            .path()
            .join(".stackspirit/projects/newname/project.db")
            .is_file(),
        "the stackspirit.toml repository must be registered"
    );
}

#[test]
fn setup_home_stops_when_a_repository_has_no_stackspirit_toml() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let repo = machine.remote.path().join("projects/plain");
    std::fs::create_dir_all(&repo).expect("repo dir");

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--repository",
            repo.to_str().expect("repo path"),
            "--apply",
            "--yes",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(5),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "handoff");
    assert_eq!(outcome["phase"], "projects", "{outcome}");
    assert_eq!(outcome["handoff"]["kind"], "owner-answer");
    assert!(
        outcome["handoff"]["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains(repo.to_str().unwrap()),
        "{outcome}"
    );
}

#[test]
fn setup_home_does_not_probe_before_approval() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_remote_stackspirit();

    let output = machine.run(&["--json", "setup", "home", "--target", "fake.example", "--apply"]);
    assert_eq!(
        output.status.code(),
        Some(5),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "handoff");
    assert_eq!(outcome["handoff"]["kind"], "approval");
    assert!(
        machine.log().is_empty(),
        "a missing --yes must not open SSH: {}",
        machine.log()
    );
}

#[test]
fn setup_control_uses_the_stackspirit_users_home_after_passwordless_setup() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_path_stackspirit();
    let stackspirit_home = machine.remote.path().join("stackspirit-home");
    machine.write_prefix_stackspirit(&stackspirit_home);
    machine.write_vault_ready();

    let output = machine
        .command()
        .env("FAKE_SUDO_MODE", "passwordless")
        .env("FAKE_STACKSPIRIT_HOME", &stackspirit_home)
        .args([
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ])
        .output()
        .expect("run setup home");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stackspirit_home.join(".stackspirit/stackspirit.db").is_file(),
        "the home must be under the stackspirit user's home"
    );
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(machine.control.path().join("setup.json")).expect("setup state"))
            .expect("setup state JSON");
    assert_eq!(
        state["remote_home"],
        format!("{}/.stackspirit", stackspirit_home.display()),
        "{state}"
    );

    let control = machine.run(&["--json", "setup", "control", "--apply"]);
    assert!(
        control.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&control.stdout),
        String::from_utf8_lossy(&control.stderr)
    );
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(machine.control.path().join("control.json")).expect("control.json"),
    )
    .expect("control JSON");
    assert_eq!(
        config["remote_home"],
        format!("{}/.stackspirit", stackspirit_home.display()),
        "{config}"
    );

    // An existing correct control.json must survive a later run even without the state.
    std::fs::remove_file(machine.control.path().join("setup.json")).expect("remove setup state");
    let control = machine.run(&["--json", "setup", "control", "--apply"]);
    assert!(
        control.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&control.stdout),
        String::from_utf8_lossy(&control.stderr)
    );
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(machine.control.path().join("control.json")).expect("control.json"),
    )
    .expect("control JSON");
    assert_eq!(
        config["remote_home"],
        format!("{}/.stackspirit", stackspirit_home.display()),
        "control must preserve the recorded home: {config}"
    );
}

#[test]
fn setup_control_uses_the_effective_home_without_a_state_file() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("passwordless");
    machine.write_path_stackspirit();
    let stackspirit_home = machine.remote.path().join("stackspirit-home");
    machine.write_prefix_stackspirit(&stackspirit_home);
    machine.write_vault_ready();

    let output = machine
        .command()
        .env("FAKE_SUDO_MODE", "passwordless")
        .env("FAKE_STACKSPIRIT_HOME", &stackspirit_home)
        .args([
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ])
        .output()
        .expect("run setup home");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_file(machine.control.path().join("setup.json")).expect("remove setup state");

    let control = machine
        .command()
        .env("FAKE_SUDO_MODE", "passwordless")
        .env("FAKE_STACKSPIRIT_HOME", &stackspirit_home)
        .args(["--json", "setup", "control", "--target", "fake.example", "--apply"])
        .output()
        .expect("run setup control");
    assert!(
        control.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&control.stdout),
        String::from_utf8_lossy(&control.stderr)
    );
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(machine.control.path().join("control.json")).expect("control.json"),
    )
    .expect("control JSON");
    assert_eq!(
        config["remote_home"],
        format!("{}/.stackspirit", stackspirit_home.display()),
        "control must use the effective home, not the login home: {config}"
    );
}

#[test]
fn setup_home_maps_claude_code_and_requires_a_login() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    machine.write_harness("claude");

    let plan = machine.run(&[
        "--json",
        "setup",
        "plan",
        "--target",
        "fake.example",
        "--harness",
        "claude-code",
        "--provider",
        "anthropic",
    ]);
    assert!(
        plan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let preflight = phase(&plan, "preflight");
    assert!(
        preflight["requires"].to_string().contains("login:claude-code"),
        "{preflight}"
    );
    assert!(
        preflight["requires"].to_string().contains("provider:anthropic"),
        "{preflight}"
    );
    let login_handoff = plan["handoffs"]
        .as_array()
        .expect("handoffs")
        .iter()
        .find(|handoff| handoff["kind"] == "login")
        .unwrap_or_else(|| panic!("missing login hand-off: {plan}"));
    assert!(
        login_handoff["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains("Sign in to claude-code"),
        "{login_handoff}"
    );
    assert!(
        !login_handoff["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains("Install claude-code"),
        "claude-code must map to the claude binary: {login_handoff}"
    );

    let args = [
        "--json",
        "setup",
        "home",
        "--target",
        "fake.example",
        "--harness",
        "claude-code",
        "--provider",
        "anthropic",
        "--apply",
        "--yes",
    ];
    let output = machine.run_with_sudo("password", &args);
    assert_eq!(
        output.status.code(),
        Some(5),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["phase"], "user", "{outcome}");
    assert_eq!(outcome["handoff"]["kind"], "login");
    assert!(
        outcome["handoff"]["prompt"]
            .as_str()
            .unwrap_or_default()
            .contains("Sign in to claude-code"),
        "{outcome}"
    );

    machine.write_login("claude-code");
    let output = machine.run_with_sudo("password", &args);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for file in ["config.toml", "stackspirit.toml"] {
        let config = std::fs::read_to_string(machine.remote.path().join(".stackspirit").join(file))
            .unwrap_or_else(|error| panic!("read {file}: {error}"));
        assert!(
            config.contains("claude-code:claude-sonnet-5-5@medium"),
            "the chosen harness must reach {file}: {config}"
        );
        assert!(
            config.contains("[providers.anthropic]"),
            "the chosen provider must reach {file}: {config}"
        );
    }
}

#[test]
fn setup_home_installs_the_per_user_binary_when_only_path_stackspirit_exists() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_path_stackspirit();
    machine.write_fake_curl();

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let installed = machine.remote.path().join(".local/bin/stackspirit");
    assert!(
        installed.is_file(),
        "setup must install the binary beside the home even when PATH has one: {}",
        installed.display()
    );
    let unit =
        std::fs::read_to_string(machine.remote.path().join(".config/systemd/user/stackspirit.service")).expect("unit");
    assert!(unit.contains("ExecStart=%h/.local/bin/stackspirit"), "{unit}");
    let log = machine.log();
    assert!(
        log.contains("--no-watchdog"),
        "the executed install must skip the watchdog: {log}"
    );
    assert!(
        log.contains("--no-service --no-cron --no-watchdog"),
        "the executed install must match the plan: {log}"
    );
    assert!(
        installed.is_file(),
        "the unit's ExecStart target must exist: {}",
        installed.display()
    );

    let plan = machine.run(&["--json", "setup", "plan", "--target", "fake.example"]);
    assert!(
        plan.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let install = phase(&plan, "install")["commands"].to_string();
    assert!(
        install.contains("--no-service --no-cron --no-watchdog"),
        "the plan and the executor must print the same installer flags: {install}"
    );
}

#[test]
fn setup_home_installs_from_a_non_traversable_login_home() {
    let machine = Machine::new();
    // The fake ssh starts every remote command from a mode-000 cwd. The fake
    // sudo does not switch uid, so this is not a real `sudo -u stackspirit` session;
    // it does reproduce the EACCES `cd .` that the target user hits in a real
    // 0700 login home, and the fake installer's `set -eu` makes the install
    // fail unless the executor starts from `/`.
    machine.write_ssh_from_an_unsearchable_cwd();
    machine.write_tools("password");
    machine.write_path_stackspirit();
    machine.write_fake_curl();

    let plan = machine.run(&["--json", "setup", "plan", "--target", "fake.example"]);
    assert!(
        plan.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&plan.stdout),
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let install = phase(&plan, "install")["commands"].to_string();
    assert!(
        install.contains("--download"),
        "the install phase must fetch the release: {install}"
    );

    let output = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let installed = machine.remote.path().join(".local/bin/stackspirit");
    assert!(
        installed.is_file(),
        "setup must install the binary from an unsearchable login home: {}",
        installed.display()
    );
    let unit =
        std::fs::read_to_string(machine.remote.path().join(".config/systemd/user/stackspirit.service")).expect("unit");
    assert!(unit.contains("ExecStart=%h/.local/bin/stackspirit"), "{unit}");
    let log = machine.log();
    assert!(
        log.contains("cd / &&"),
        "the installer must start from a traversable directory: {log}"
    );
    assert!(
        log.contains("--no-service --no-cron --no-watchdog"),
        "the executed install must match the plan: {log}"
    );
}

#[test]
fn setup_home_treats_root_without_sudo_as_no_sudo() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    // Mount the fake remote as a root login whose sudo is not passwordless. The code
    // path is the same as a machine with no sudo binary.
    let plan = machine
        .command()
        .env("FAKE_LOGIN_USER", "root")
        .env("FAKE_SUDO_MODE", "password")
        .args(["--json", "setup", "plan", "--target", "fake.example"])
        .output()
        .expect("run setup plan");
    assert!(
        plan.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&plan.stdout),
        String::from_utf8_lossy(&plan.stderr)
    );
    let plan = json(&plan);
    let commands = plan["phases"]
        .as_array()
        .expect("phases")
        .iter()
        .map(|phase| phase["commands"].to_string())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        !commands.contains("\"sudo\""),
        "a root no-sudo plan must not wrap commands in sudo: {commands}"
    );

    let output = machine
        .command()
        .env("FAKE_LOGIN_USER", "root")
        .env("FAKE_SUDO_MODE", "password")
        .args([
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ])
        .output()
        .expect("run setup home");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    let user = outcome["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "user.mode")
        .expect("user.mode check");
    assert!(
        user["detail"].as_str().unwrap_or_default().contains("no-sudo mode"),
        "{user}"
    );
    assert!(user["detail"].as_str().unwrap_or_default().contains("root"), "{user}");
    assert!(
        machine.useradd_log().is_empty(),
        "root/no-sudo must not create stackspirit"
    );
    assert!(
        !machine.log().contains("'sudo' '-u'"),
        "root/no-sudo must not switch users: {}",
        machine.log()
    );
    assert!(
        machine.remote.path().join(".stackspirit/stackspirit.db").is_file(),
        "the home must be created as the current user"
    );
}

#[test]
fn setup_control_writes_control_home() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let home = machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    );
    assert!(
        home.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&home.stderr)
    );
    machine.write_remote_snapshot(&machine.remote.path().join(".stackspirit"));

    let output = machine.run(&["--json", "setup", "control", "--apply"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcome = json(&output);
    assert_eq!(outcome["status"], "ok", "{outcome}");
    let control = machine.control.path();
    assert!(control.join("control.json").is_file());
    assert!(control.join("spool").is_dir());
    assert!(control.join("surfaces.json").is_file());
    assert!(control.join("tunnels.json").is_file());
    assert!(control.join("nodes.json").is_file());
    assert!(control.join("setup.json").is_file());
    assert!(
        control.join("snapshot.json").is_file(),
        "control must fetch the home snapshot into the cache"
    );
    assert!(
        control.join("snapshot.meta.json").is_file(),
        "the cache needs its fetch time"
    );
    let snapshot_check = outcome["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "control.snapshot")
        .expect("control.snapshot check");
    assert_eq!(snapshot_check["status"], "ok", "{snapshot_check}");
    assert!(
        outcome["changed"]
            .as_array()
            .expect("changed")
            .iter()
            .any(|path| path.as_str().unwrap_or_default().ends_with("snapshot.json")),
        "the first control run must report the new cache: {outcome}"
    );
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(control.join("control.json")).expect("control.json"))
            .expect("control JSON");
    assert_eq!(config["role"], "control");
    assert_eq!(config["home"], "fresh-vps");
    assert_eq!(config["ssh_target"], "fake.example");
    assert_eq!(
        config["remote_home"],
        format!("{}/.stackspirit", machine.remote.path().display())
    );
    assert!(
        !control.join("supervisor.lock").exists(),
        "a control machine must not install a supervisor"
    );

    let second = machine.run(&["--json", "setup", "control", "--apply"]);
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let outcome = json(&second);
    assert_eq!(
        outcome["changed"].as_array().expect("changed"),
        &Vec::<Value>::new(),
        "a second control run must not rewrite the same files: {outcome}"
    );
}

#[test]
fn setup_control_plan_lists_the_snapshot_cache_and_changes_nothing() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let output = machine.run(&["--json", "setup", "control", "--target", "fake.example"]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let plan = json(&output);
    let files = phase(&plan, "control")["files"]
        .as_array()
        .expect("control files")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    for wanted in ["snapshot.json", "snapshot.meta.json"] {
        assert!(
            files.iter().any(|file| file.ends_with(wanted)),
            "the control plan must list {wanted}: {files:?}"
        );
    }
    assert!(
        !machine.control.path().join("control.json").exists(),
        "setup control without --apply must not write the control home"
    );
}

#[test]
fn embedded_service_unit_matches_the_framework_template() {
    let embedded = include_str!("../src/setup/stackspirit.service");
    let template = include_str!("../../../framework/templates/scripts/stackspirit.service");
    assert_eq!(
        embedded, template,
        "the embedded unit must match framework/templates/scripts/stackspirit.service"
    );
}

#[test]
fn service_template_sets_the_home_and_runs_stackspirit() {
    let text = include_str!("../src/setup/stackspirit.service");
    assert!(
        text.contains("Environment=STACKSPIRIT_HOME=%h/.stackspirit\n"),
        "{text}"
    );
    assert!(text.contains("WorkingDirectory=%h/.stackspirit\n"), "{text}");
    assert!(
        text.contains("ExecStart=%h/.local/bin/stackspirit up --foreground"),
        "{text}"
    );
}

/// Runs `setup home --apply` against `machine` and returns the process output.
fn setup_home_apply(machine: &Machine) -> std::process::Output {
    machine.run_with_sudo(
        "password",
        &[
            "--json",
            "setup",
            "home",
            "--target",
            "fake.example",
            "--apply",
            "--yes",
        ],
    )
}

#[test]
fn setup_home_rewrites_an_existing_unit_in_place() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();
    let dir = machine.remote.path().join(".config/systemd/user");
    std::fs::create_dir_all(&dir).expect("unit dir");
    std::fs::write(
        dir.join("stackspirit.service"),
        "[Service]\nExecStart=/old/stackspirit\n",
    )
    .expect("old unit");

    let output = setup_home_apply(&machine);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("stackspirit.service")).expect("unit"),
        include_str!("../src/setup/stackspirit.service"),
        "the unit is rewritten in place"
    );
    let log = machine.tools_log();
    assert_eq!(
        log.matches("enable --now stackspirit.service").count(),
        1,
        "exactly one enable/start call: {log}"
    );
}

#[test]
fn setup_home_installs_the_unit_on_a_fresh_host() {
    let machine = Machine::new();
    machine.write_ssh();
    machine.write_tools("password");
    machine.write_remote_stackspirit();

    let output = setup_home_apply(&machine);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dir = machine.remote.path().join(".config/systemd/user");
    let unit = std::fs::read_to_string(dir.join("stackspirit.service")).expect("fresh unit");
    assert_eq!(unit, include_str!("../src/setup/stackspirit.service"));
    assert!(unit.contains("Environment=STACKSPIRIT_HOME=%h/.stackspirit"), "{unit}");
    let log = machine.tools_log();
    assert_eq!(log.matches("enable --now stackspirit.service").count(), 1, "{log}");
}
