//! Hermetic orchestrator-host tests: a fake app script, a temporary agent home and a fake
//! transport. No real opencode/claude binary, home directory, network or tmux server is used.

use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use stackspirit_agent::orchestrator::ORCHESTRATOR_LOCAL_INSTRUCTIONS;
use stackspirit_agent::{
    AgentClient, AgentClock, AgentConfig, AgentError, FrameRead, FrameStream, NodeKey, OrchestratorConfig,
    OrchestratorHost, RunOptions, RunOutcome, SurfaceAttachment, SurfaceBinding, Transport, validate_name,
};
use stackspirit_protocol::{
    AGENT_PROTOCOL, AgentFrame, AgentRole, NodeName, OrchestratorApp, OrchestratorCommand, OrchestratorError,
    OrchestratorLocation, OrchestratorNodeState, ProjectName, SessionId, SurfaceId, Timestamp,
};

const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const SURFACE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const SESSION_TWO: &str = "01ARZ3NDEKTSV4RRFFQ69G5FBV";
const SURFACE_TWO: &str = "01ARZ3NDEKTSV4RRFFQ69G5FBW";
const SESSION_THREE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FCV";
const SURFACE_THREE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FCW";
const PROJECT: &str = "stackspirit";

fn session(value: &str) -> SessionId {
    SessionId::parse(value).expect("session id")
}

fn surface(value: &str) -> SurfaceId {
    SurfaceId(value.to_owned())
}

fn project() -> ProjectName {
    ProjectName::parse(PROJECT).expect("project")
}

fn node() -> NodeName {
    NodeName::parse("mac-studio").expect("node slug")
}

/// Builds a service password at runtime so no secret-shaped literal is committed.
fn service_password() -> String {
    format!("stackspirit-test-{}", "P".repeat(24))
}

fn agent_state(root: &Path) -> PathBuf {
    let state = root.join("agent");
    fs::create_dir_all(&state).expect("state dir");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).expect("state mode");
    state
}

fn project_root(root: &Path) -> PathBuf {
    let project = root.join("project");
    fs::create_dir_all(&project).expect("project dir");
    project
}

fn write_binding(state: &Path, surface: &SurfaceId, session: &SessionId) {
    let dir = state.join("surfaces").join(&surface.0);
    fs::create_dir_all(&dir).expect("surface dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("surface mode");
    fs::write(dir.join("session"), session.as_str()).expect("session binding");
    write_surface_state(&dir, "paired");
}

fn write_surface_state(dir: &Path, state: &str) {
    let path = dir.join("state");
    fs::write(&path, state).expect("surface state");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("surface state mode");
}

fn revoke_binding(state: &Path, surface: &SurfaceId) {
    write_surface_state(&state.join("surfaces").join(&surface.0), "revoked");
}

/// Temp dir that reaps every fake-app shim whose command line lives under it when dropped,
/// so a panicking or finished test can never leave a `/tmp/.tmp*/*.sh` loop orphaned. The
/// shims also exit on their own when their parent dies or after a 60 second ceiling.
struct ShimDir {
    inner: tempfile::TempDir,
}

impl ShimDir {
    fn path(&self) -> &Path {
        self.inner.path()
    }
}

impl Drop for ShimDir {
    fn drop(&mut self) {
        reap_shims_under(self.inner.path());
    }
}

fn shim_tempdir() -> ShimDir {
    ShimDir {
        inner: tempfile::tempdir().expect("temp dir"),
    }
}

/// SIGKILLs every process whose command line mentions `root`, then waits briefly for them to go.
fn reap_shims_under(root: &Path) -> usize {
    let needle = root.display().to_string();
    let me = std::process::id();
    let mut killed = Vec::new();
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
                    continue;
                };
                if pid == me {
                    continue;
                }
                let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
                    continue;
                };
                if String::from_utf8_lossy(&cmdline).contains(&needle) {
                    let _ = std::process::Command::new("kill")
                        .args(["-KILL", &pid.to_string()])
                        .status();
                    killed.push(pid);
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && killed.iter().any(|pid| Path::new(&format!("/proc/{pid}")).exists()) {
            // A killed child stays a zombie until its parent reaps it; a zombie has no cmdline.
            if killed.iter().all(|pid| {
                fs::read(format!("/proc/{pid}/cmdline"))
                    .map(|c| c.is_empty())
                    .unwrap_or(true)
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = std::process::Command::new("ps")
            .args(["-ax", "-o", "pid=,command="])
            .output()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let trimmed = line.trim_start();
                let mut parts = trimmed.splitn(2, char::is_whitespace);
                let Some(pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
                    continue;
                };
                let cmd = parts.next().unwrap_or("");
                if pid == me || !cmd.contains(&needle) {
                    continue;
                }
                let _ = std::process::Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
                killed.push(pid);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && killed.iter().any(|pid| running(*pid)) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    killed.len()
}

#[test]
fn shim_dir_reaps_fake_app_on_drop() {
    let root = shim_tempdir();
    let script = root.path().join("orphan-app.sh");
    let body = "#!/bin/sh\nparent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n";
    fs::write(&script, body).expect("script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("mode");
    let mut child = std::process::Command::new(&script).spawn().expect("spawn shim");
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(100));
    assert!(child.try_wait().expect("try_wait").is_none(), "shim should be running");
    let started = Instant::now();
    drop(root);
    let status = child.wait().expect("wait");
    assert!(!status.success(), "shim must have been killed, got {status:?}");
    assert!(started.elapsed() < Duration::from_secs(3), "shim exited promptly");
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn shim_exits_when_parent_dies() {
    let root = shim_tempdir();
    let script = root.path().join("parent-app.sh");
    let pidfile = root.path().join("shim.pid");
    let body = "#!/bin/sh\nparent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n";
    fs::write(&script, body).expect("script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("mode");
    // An intermediate shell starts the shim in the background, records its pid and exits.
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("{} & echo $! > {}", script.display(), pidfile.display()))
        .status()
        .expect("launcher");
    assert!(status.success());
    let pid: u32 = fs::read_to_string(&pidfile)
        .expect("pid")
        .trim()
        .parse()
        .expect("pid number");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "orphaned shim must exit by itself"
    );
}

fn write_config(state: &Path, config: &OrchestratorConfig) {
    let path = OrchestratorHost::config_path(state, &config.name).expect("config path");
    fs::create_dir_all(path.parent().expect("config parent")).expect("config dir");
    fs::write(&path, serde_json::to_vec_pretty(config).expect("config json")).expect("config");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("config mode");
}

fn fake_app(root: &Path, label: &str, password: &str) -> (PathBuf, PathBuf) {
    let script = root.join(format!("{label}-app.sh"));
    let count = root.join(format!("{label}-pids"));
    let body = format!(
        "#!/bin/sh\n\
         set -eu\n\
         count=\"$1\"\n\
         password=\"{password}\"\n\
         printf '%s\\n' \"$$\" >> \"$count\"\n\
         pwd > \"$count.cwd\"\n\
         env > \"$count.env\"\n\
         if [ -n \"${{OPENCODE_CONFIG_DIR:-}}\" ]; then\n\
           cat \"$OPENCODE_CONFIG_DIR/opencode.json\" > \"$count.seen-opencode.json\"\n\
           cat \"$OPENCODE_CONFIG_DIR/AGENTS.md\" > \"$count.seen-agents.md\"\n\
         fi\n\
         state=\"${{XDG_STATE_HOME:?}}/opencode\"\n\
         mkdir -p \"$state\"\n\
         umask 077\n\
         printf '{{\"version\":\"2.0.28\",\"port\":54321,\"url\":\"http://127.0.0.1:54321\",\"password\":\"%s\",\"pid\":%s}}\\n' \"$password\" \"$$\" > \"$state/service.json\"\n\
         chmod 600 \"$state/service.json\"\n\
         parent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n"
    );
    fs::write(&script, body).expect("fake app");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("fake app mode");
    (script, count)
}

fn pid_count(count: &Path) -> usize {
    fs::read_to_string(count)
        .map(|text| text.lines().filter(|line| !line.is_empty()).count())
        .unwrap_or(0)
}

fn last_pid(count: &Path) -> u32 {
    fs::read_to_string(count)
        .expect("pid file")
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .next_back()
        .expect("a recorded pid")
}

/// Returns one value from the environment snapshot the fake app wrote.
fn env_value(env: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    env.lines()
        .find_map(|line| line.strip_prefix(&prefix).map(str::to_owned))
}

/// Returns the argument after `flag` in an argv list.
fn arg_after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let position = args
        .iter()
        .position(|arg| arg == flag)
        .unwrap_or_else(|| panic!("{flag} missing from {args:?}"));
    args.get(position + 1)
        .unwrap_or_else(|| panic!("{flag} has no value in {args:?}"))
}

fn inode(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).expect("metadata").ino()
}

fn directory_names(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .expect("directory")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_private_file(path: &Path) {
    let mode = fs::metadata(path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{} is not 0600", path.display());
}

fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_until(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("condition did not become true");
}

fn start_command(name: &str, app: OrchestratorApp) -> OrchestratorCommand {
    OrchestratorCommand::Start {
        request_id: format!("req-start-{name}"),
        name: name.to_owned(),
        app,
        project: Some(project()),
    }
}

fn stop_command(name: &str) -> OrchestratorCommand {
    OrchestratorCommand::Stop {
        request_id: format!("req-stop-{name}"),
        name: name.to_owned(),
    }
}

fn resume_command(name: &str) -> OrchestratorCommand {
    OrchestratorCommand::Resume {
        request_id: format!("req-resume-{name}"),
        name: name.to_owned(),
    }
}

#[derive(Default)]
struct RecordingLink {
    attached: Vec<SurfaceBinding>,
    detached: Vec<SurfaceBinding>,
    fail_attach: bool,
    remove_on_attach: Option<PathBuf>,
}

impl SurfaceAttachment for RecordingLink {
    fn attach(&mut self, binding: &SurfaceBinding) -> Result<(), OrchestratorError> {
        if self.fail_attach {
            return Err(OrchestratorError::new(
                "attach_failed",
                "the surface attach frame could not be sent to the home",
                true,
            ));
        }
        if let Some(path) = self.remove_on_attach.as_ref() {
            let _ = fs::remove_file(path);
        }
        self.attached.push(binding.clone());
        Ok(())
    }

    fn detach(&mut self, binding: &SurfaceBinding) -> Result<(), OrchestratorError> {
        self.detached.push(binding.clone());
        Ok(())
    }
}

fn host_with_app(state: &Path, script: &Path, count: &Path, _password: &str) -> OrchestratorHost {
    OrchestratorHost::new(state)
        .with_startup(Duration::from_secs(5))
        .with_stop_grace(Duration::from_millis(300))
        .with_app_command(
            OrchestratorApp::Opencode,
            script.display().to_string(),
            vec![count.display().to_string()],
        )
}

fn bind(state: &Path, name: &str, surface_id: &str, session_id: &str, working: &Path, script: &Path, count: &Path) {
    write_binding(state, &surface(surface_id), &session(session_id));
    write_config(
        state,
        &OrchestratorConfig {
            name: name.to_owned(),
            app: OrchestratorApp::Opencode,
            project: Some(project()),
            session: Some(session(session_id)),
            surface: Some(surface(surface_id)),
            command: Some(script.display().to_string()),
            args: vec![count.display().to_string()],
            working_dir: Some(working.display().to_string()),
            service_json: Some(
                OrchestratorHost::dir(state, name)
                    .expect("dir")
                    .join(".opencode/state/opencode/service.json")
                    .display()
                    .to_string(),
            ),
        },
    );
}

#[test]
fn orchestrator_start_materializes_0600_config_and_starts_one_host() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "one", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("one", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Running);
    assert_eq!(link.attached.len(), 1);
    assert_eq!(link.attached[0].surface, surface(SURFACE));
    assert_eq!(link.attached[0].session, session(SESSION));

    let config_path = OrchestratorHost::config_path(&state, "one").expect("config path");
    let metadata = fs::metadata(&config_path).expect("config metadata");
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    let config: OrchestratorConfig =
        serde_json::from_slice(&fs::read(&config_path).expect("config bytes")).expect("config");
    assert_eq!(config.app, OrchestratorApp::Opencode);
    assert_eq!(config.project, Some(project()));
    assert_eq!(config.session, Some(session(SESSION)));
    assert_eq!(config.surface, Some(surface(SURFACE)));

    let host_path = OrchestratorHost::host_path(&state, "one").expect("host path");
    assert_eq!(
        fs::metadata(&host_path).expect("host metadata").permissions().mode() & 0o777,
        0o600
    );
    let host_state = host.state("one").expect("host state").expect("state exists");
    let pid = host_state.pid.expect("pid");
    assert_eq!(host_state.state, OrchestratorNodeState::Running);
    assert!(process_alive(pid));
    assert_eq!(pid_count(&count), 1);

    let result = host.stop(&stop_command("one"), &mut link);
    assert!(result.accepted);
    assert_eq!(result.state, OrchestratorNodeState::Stopped);
    wait_until(|| !process_alive(pid));
    assert!(!host_path.exists());
    assert_eq!(link.detached.len(), 1);
}

#[test]
fn orchestrator_duplicate_start_is_idempotent() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "dup", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let first = host.start(
        &start_command("dup", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(first.accepted);
    let dir = OrchestratorHost::dir(&state, "dup").expect("dir");
    let agents = fs::read_to_string(dir.join("AGENTS.md")).expect("instructions");
    let opencode = fs::read(dir.join("opencode.json")).expect("opencode config");
    let pid = host.state("dup").expect("state").expect("running").pid.expect("pid");
    let second = host.start(
        &start_command("dup", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(second.accepted, "{second:?}");
    assert_eq!(second.state, OrchestratorNodeState::Running);
    assert_eq!(pid_count(&count), 1, "a duplicate start spawned no second app");
    assert_eq!(host.state("dup").expect("state").expect("running").pid, Some(pid));
    assert_eq!(link.attached.len(), 1, "a running host is not attached twice");
    assert_eq!(
        fs::read_to_string(dir.join("AGENTS.md")).expect("instructions"),
        agents,
        "a duplicate start keeps the app files idempotent"
    );
    assert_eq!(
        fs::read(dir.join("opencode.json")).expect("opencode config"),
        opencode,
        "a duplicate start keeps the app files idempotent"
    );

    host.stop(&stop_command("dup"), &mut link);
}

#[test]
fn orchestrator_stop_kills_only_its_own_host_and_detaches() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    let password = service_password();
    let (script, count_one) = fake_app(root.path(), "stop-one", &password);
    let (script_two, count_two) = fake_app(root.path(), "stop-two", &password);
    let host = host_with_app(&state, &script, &count_one, &password);
    bind(&state, "one", SURFACE, SESSION, &working, &script, &count_one);
    bind(
        &state,
        "two",
        SURFACE_TWO,
        SESSION_TWO,
        &working,
        &script_two,
        &count_two,
    );
    let mut link = RecordingLink::default();

    let first = host.start(
        &start_command("one", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(first.accepted, "{first:?}");
    let second = host.start(
        &start_command("two", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(second.accepted, "{second:?}");
    let one_pid = last_pid(&count_one);
    let two_pid = last_pid(&count_two);
    assert!(process_alive(one_pid) && process_alive(two_pid));

    let stopped = host.stop(&stop_command("one"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    wait_until(|| !process_alive(one_pid));
    assert!(process_alive(two_pid), "the second host keeps running");
    assert_eq!(link.detached.len(), 1);
    assert_eq!(link.detached[0].surface, surface(SURFACE));
    assert_eq!(link.detached[0].session, session(SESSION));

    host.stop(&stop_command("two"), &mut link);
    wait_until(|| !process_alive(two_pid));
}

#[test]
fn orchestrator_resume_starts_again_after_stop() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "resume", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let started = host.start(
        &start_command("resume", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted);
    let first_pid = last_pid(&count);
    let stopped = host.stop(&stop_command("resume"), &mut link);
    assert!(stopped.accepted);
    wait_until(|| !process_alive(first_pid));

    let resumed = host.start(&resume_command("resume"), None, &mut link);
    assert!(resumed.accepted, "{resumed:?}");
    assert_eq!(resumed.state, OrchestratorNodeState::Running);
    let second_pid = last_pid(&count);
    assert_ne!(first_pid, second_pid);
    assert!(process_alive(second_pid));
    assert_eq!(pid_count(&count), 2);
    assert_eq!(link.attached.len(), 2);

    host.stop(&stop_command("resume"), &mut link);
    wait_until(|| !process_alive(second_pid));
}

fn portable_config(name: &str) -> OrchestratorConfig {
    OrchestratorConfig {
        name: name.to_owned(),
        app: OrchestratorApp::Opencode,
        project: Some(project()),
        session: Some(session(SESSION)),
        surface: Some(surface(SURFACE)),
        command: None,
        args: Vec::new(),
        working_dir: None,
        service_json: None,
    }
}

#[test]
fn orchestrator_resume_rebinds_a_stale_working_dir_to_the_mapped_checkout() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    let stale = root.path().join("stale");
    fs::create_dir_all(&stale).expect("stale dir");
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let mut config = portable_config("stale");
    config.working_dir = Some(stale.display().to_string());
    write_config(&state, &config);
    let password = service_password();
    let (script, count) = fake_app(root.path(), "stale", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let resumed = host.start(&resume_command("stale"), Some(&working), &mut link);
    assert!(resumed.accepted, "{resumed:?}");
    let cwd = fs::read_to_string(format!("{}.cwd", count.display())).expect("cwd");
    assert_eq!(
        fs::canonicalize(cwd.trim()).expect("cwd"),
        fs::canonicalize(&working).expect("working"),
        "the app runs in the mapped checkout, not the stale directory"
    );
    let stored = host.config("stale").expect("config").expect("stored");
    assert_eq!(
        stored.working_dir.as_deref(),
        Some(working.display().to_string().as_str())
    );
    host.stop(&stop_command("stale"), &mut link);
}

#[test]
fn orchestrator_resume_materializes_launch_fields_of_a_moved_config() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_config(&state, &portable_config("moved"));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "moved", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let resumed = host.start(&resume_command("moved"), Some(&working), &mut link);
    assert!(resumed.accepted, "{resumed:?}");
    assert_eq!(pid_count(&count), 1);
    let cwd = fs::read_to_string(format!("{}.cwd", count.display())).expect("cwd");
    assert_eq!(
        fs::canonicalize(cwd.trim()).expect("cwd"),
        fs::canonicalize(&working).expect("working")
    );

    let stored = host.config("moved").expect("config").expect("stored");
    assert_eq!(stored.command.as_deref(), Some(script.display().to_string().as_str()));
    assert_eq!(
        stored.working_dir.as_deref(),
        Some(working.display().to_string().as_str())
    );
    let service = OrchestratorHost::dir(&state, "moved")
        .expect("dir")
        .join(".opencode/state/opencode/service.json");
    assert_eq!(
        stored.service_json.as_deref(),
        Some(service.display().to_string().as_str())
    );
    assert_eq!(stored.session, Some(session(SESSION)));
    assert_eq!(stored.surface, Some(surface(SURFACE)));
    assert_eq!(stored.project, Some(project()));
    assert_eq!(stored.app, OrchestratorApp::Opencode);

    host.stop(&stop_command("moved"), &mut link);
}

#[test]
fn orchestrator_resume_without_a_local_checkout_is_project_not_mapped() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_config(&state, &portable_config("unmapped"));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "unmapped", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let outcome = host.prepare_start(&resume_command("unmapped"), None);
    let stackspirit_agent::PrepareOutcome::Failed(result) = outcome else {
        panic!("a moved config without a checkout must not start");
    };
    assert_eq!(result.error.expect("error").code, "project_not_mapped");
    assert_eq!(pid_count(&count), 0);
}

#[test]
fn orchestrator_missing_binary_returns_a_typed_error_and_leaves_no_state() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let missing = root.path().join("no-such-app");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_app_command(
            OrchestratorApp::Opencode,
            missing.display().to_string(),
            vec!["--fake".to_owned()],
        );
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("missing", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Failed);
    let error = result.error.expect("typed error");
    assert_eq!(error.code, "spawn_failed");
    // The detail names the safe program, never its path or argv.
    assert!(error.message.contains("`no-such-app`"), "{}", error.message);
    assert!(
        !error.message.contains(&missing.display().to_string()),
        "{}",
        error.message
    );
    assert!(!error.message.contains("--fake"), "{}", error.message);
    assert!(link.attached.is_empty());
    assert!(
        host.state("missing").expect("state").is_none(),
        "no partial host state is left"
    );
    assert!(fs::metadata(OrchestratorHost::host_path(&state, "missing").expect("path")).is_err());
}

#[test]
fn orchestrator_failed_attach_returns_a_typed_error_and_leaves_no_host() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "attach-fail", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink {
        fail_attach: true,
        ..RecordingLink::default()
    };

    let result = host.start(
        &start_command("attach-fail", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Failed);
    let error = result.error.expect("typed error");
    assert_eq!(error.code, "attach_failed");
    assert!(!error.message.contains(&state.display().to_string()));
    assert!(link.attached.is_empty());
    assert!(host.state("attach-fail").expect("state").is_none());
    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));
}

#[test]
fn orchestrator_bad_service_json_is_typed_and_leaves_no_host() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let script = root.path().join("bad-service.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         state=\"${XDG_STATE_HOME:?}/opencode\"\n\
         mkdir -p \"$state\"\n\
         umask 077\n\
         printf '{not json}\\n' > \"$state/service.json\"\n\
         parent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n",
    )
    .expect("bad script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_app_command(OrchestratorApp::Opencode, script.display().to_string(), Vec::new());
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("bad-json", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    let error = result.error.expect("typed error");
    assert_eq!(error.code, "config_invalid");
    assert!(!error.message.contains(&state.display().to_string()));
    assert!(host.state("bad-json").expect("state").is_none());
    assert!(link.attached.is_empty());
}

#[test]
fn orchestrator_macos_stdout_readiness_materializes_0600_service_json() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = format!("topsecret-macos-{}", "P".repeat(20));
    let script = root.path().join("macos-opencode.sh");
    fs::write(
        &script,
        "#!/bin/sh\n\
         printf 'server listening on http://127.0.0.1:43123\\n'\n\
         printf 'server password topsecret-macos-%s\\n' \"PPPPPPPPPPPPPPPPPPPP\"\n\
         parent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n",
    )
    .expect("stdout app");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(5))
        .with_stop_grace(Duration::from_millis(300))
        .with_app_command(OrchestratorApp::Opencode, script.display().to_string(), Vec::new());
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("macos-stdout", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Running);

    let config = host
        .config("macos-stdout")
        .expect("config")
        .expect("materialized config");
    let service_path = PathBuf::from(config.service_json.expect("service.json path"));
    assert!(service_path.is_file(), "stdout readiness writes service.json");
    assert_private_file(&service_path);
    let service: serde_json::Value =
        serde_json::from_slice(&fs::read(&service_path).expect("service bytes")).expect("service json");
    assert_eq!(service["url"], "http://127.0.0.1:43123");
    assert_eq!(service["port"], 43123);
    assert_eq!(service["password"], password.as_str());

    let dir = OrchestratorHost::dir(&state, "macos-stdout").expect("dir");
    let host_state =
        fs::read_to_string(OrchestratorHost::host_path(&state, "macos-stdout").expect("path")).expect("host state");
    let record = fs::read_to_string(dir.join("orchestrator.json")).expect("record");
    for text in [
        serde_json::to_string(&result).expect("result json"),
        format!("{result:?}"),
        host_state,
        record,
    ] {
        assert!(!text.contains(&password), "{text}");
        assert!(!text.contains("43123"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains(&state.display().to_string()), "{text}");
    }

    host.stop(&stop_command("macos-stdout"), &mut link);
}

#[test]
fn orchestrator_app_exits_before_ready_is_typed() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let script = root.path().join("exit-before-ready.sh");
    fs::write(&script, "#!/bin/sh\nexit 7\n").expect("exit app");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_app_command(OrchestratorApp::Opencode, script.display().to_string(), Vec::new());
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("exit-early", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Failed);
    assert_eq!(result.error.expect("error").code, "app_exited");
    assert!(host.state("exit-early").expect("state").is_none());
    assert!(link.attached.is_empty());
}

#[test]
fn orchestrator_service_timeout_is_typed() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let script = root.path().join("silent-app.sh");
    fs::write(&script, "#!/bin/sh\nparent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n").expect("silent app");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_millis(200))
        .with_app_command(OrchestratorApp::Opencode, script.display().to_string(), Vec::new());
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("timeout", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Failed);
    assert_eq!(result.error.expect("error").code, "service_timeout");
    assert!(host.state("timeout").expect("state").is_none());
}

#[test]
fn orchestrator_missing_default_binary_is_capability_missing() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let empty = root.path().join("empty-bin");
    fs::create_dir_all(&empty).expect("empty bin");
    let host = OrchestratorHost::new(&state)
        .with_path_lookup(&empty)
        .with_app_home(root.path().join("no-home"));

    let outcome = host.prepare_start(&start_command("no-opencode", OrchestratorApp::Opencode), Some(&working));
    match outcome {
        stackspirit_agent::PrepareOutcome::Failed(result) => {
            assert_eq!(result.state, OrchestratorNodeState::Failed);
            let error = result.error.expect("error");
            assert_eq!(error.code, "capability_missing");
            assert!(error.message.contains("opencode"), "{}", error.message);
            assert!(
                !error.message.contains(&empty.display().to_string()),
                "{}",
                error.message
            );
        }
        other => panic!("expected capability_missing, got {other:?}"),
    }
    assert!(host.state("no-opencode").expect("state").is_none());
}

#[test]
fn orchestrator_capability_check_finds_a_binary_in_the_app_home() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let empty = root.path().join("empty-bin");
    fs::create_dir_all(&empty).expect("empty bin");
    let home = root.path().join("home");
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin).expect("home bin");
    fs::write(bin.join("opencode"), "#!/bin/sh\nexit 0\n").expect("opencode");
    fs::set_permissions(bin.join("opencode"), fs::Permissions::from_mode(0o700)).expect("mode");
    let host = OrchestratorHost::new(&state)
        .with_path_lookup(&empty)
        .with_app_home(&home);
    let outcome = host.prepare_start(
        &start_command("home-opencode", OrchestratorApp::Opencode),
        Some(&working),
    );
    if let stackspirit_agent::PrepareOutcome::Failed(result) = outcome {
        assert_ne!(result.error.expect("error").code, "capability_missing");
    }
}

#[test]
fn orchestrator_binding_prefers_the_surface_of_the_configured_session() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    std::thread::sleep(std::time::Duration::from_millis(50));
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    let (script, count) = fake_app(root.path(), "bind-pref", &service_password());
    write_config(
        &state,
        &move_host_config(
            &state,
            "bind-pref",
            &script,
            &count,
            OrchestratorApp::Chat,
            Some(session(SESSION)),
            None,
        ),
    );
    let binding = OrchestratorHost::new(&state)
        .resolve_current_binding("bind-pref")
        .expect("binding")
        .expect("a binding");
    assert_eq!(binding.surface, surface(SURFACE));
    assert_eq!(binding.session, session(SESSION));
}

#[test]
fn orchestrator_chat_default_command_carries_the_session_and_holds_stdin() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let bin = root.path().join("bin");
    fs::create_dir_all(&bin).expect("bin dir");
    let record = root.path().join("chat-record");
    let script = bin.join("stackspirit");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" > \"{}.args\"\n\
             printf '%s\\n' \"${{STACKSPIRIT_AGENT_HOME:-}}\" > \"{}.home\"\n\
             while read line; do :; done\n",
            record.display(),
            record.display()
        ),
    )
    .expect("fake stackspirit");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_stop_grace(Duration::from_millis(300))
        .with_path_lookup(&bin);
    let mut link = RecordingLink::default();
    let command = OrchestratorCommand::Start {
        request_id: "req-start-chat".to_owned(),
        name: "chat".to_owned(),
        app: OrchestratorApp::Chat,
        project: None,
    };

    let result = host.start(&command, None, &mut link);
    assert!(result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Running);
    let config = host.config("chat").expect("config").expect("chat config");
    assert_eq!(
        config.args,
        vec!["chat".to_owned(), "--agent".to_owned(), SESSION.to_owned()]
    );
    let args = fs::read_to_string(format!("{}.args", record.display())).expect("args");
    assert_eq!(args.trim(), format!("chat --agent {SESSION}"));
    let home = fs::read_to_string(format!("{}.home", record.display())).expect("home");
    assert_eq!(
        home.trim(),
        state.display().to_string(),
        "stackspirit chat must use the agent state that started it"
    );
    let pid = host.state("chat").expect("state").expect("running").pid.expect("pid");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        process_alive(pid),
        "the piped stdin handle must keep `stackspirit chat` alive past EOF"
    );

    host.stop(&stop_command("chat"), &mut link);
    wait_until(|| !process_alive(pid));
}

#[test]
fn orchestrator_claude_holds_stdin_and_reports_an_early_exit() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let record = root.path().join("claude-record");
    let script = root.path().join("fake-claude.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\n\
             printf 'started\\n' > \"{}.started\"\n\
             while read line; do :; done\n",
            record.display()
        ),
    )
    .expect("fake claude");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_stop_grace(Duration::from_millis(300))
        .with_app_command(OrchestratorApp::ClaudeCode, script.display().to_string(), Vec::new());
    let mut link = RecordingLink::default();
    let command = OrchestratorCommand::Start {
        request_id: "req-start-claude".to_owned(),
        name: "claude".to_owned(),
        app: OrchestratorApp::ClaudeCode,
        project: None,
    };

    let result = host.start(&command, None, &mut link);
    assert!(result.accepted, "{result:?}");
    let pid = host.state("claude").expect("state").expect("running").pid.expect("pid");
    std::thread::sleep(Duration::from_millis(100));
    assert!(process_alive(pid), "claude keeps a piped stdin handle");
    host.stop(&stop_command("claude"), &mut link);
    wait_until(|| !process_alive(pid));

    let early = root.path().join("claude-exits.sh");
    fs::write(&early, "#!/bin/sh\nexit 3\n").expect("early claude");
    fs::set_permissions(&early, fs::Permissions::from_mode(0o700)).expect("script mode");
    let host = OrchestratorHost::new(&state).with_app_command(
        OrchestratorApp::ClaudeCode,
        early.display().to_string(),
        Vec::new(),
    );
    let result = host.start(
        &OrchestratorCommand::Start {
            request_id: "req-start-claude-early".to_owned(),
            name: "claude-early".to_owned(),
            app: OrchestratorApp::ClaudeCode,
            project: None,
        },
        None,
        &mut link,
    );
    assert!(!result.accepted, "{result:?}");
    assert_eq!(result.error.expect("error").code, "app_exited");
    assert!(host.state("claude-early").expect("state").is_none());
}

#[test]
fn orchestrator_never_logs_the_port_password_or_absolute_path() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "redact", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("redact", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    let serialized = serde_json::to_string(&result).expect("result json");
    let host_state =
        fs::read_to_string(OrchestratorHost::host_path(&state, "redact").expect("path")).expect("host state");
    let config = fs::read_to_string(OrchestratorHost::config_path(&state, "redact").expect("path")).expect("config");
    let state_text = state.display().to_string();
    for text in [&serialized, &host_state] {
        assert!(!text.contains(&password), "{text}");
        assert!(!text.contains("54321"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains(&state_text), "{text}");
        assert!(!text.contains(&working.display().to_string()), "{text}");
    }
    assert!(
        !config.contains(&password),
        "the service password is not copied into config"
    );

    let missing = root.path().join("absent-app");
    let other = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(2))
        .with_app_command(OrchestratorApp::Opencode, missing.display().to_string(), Vec::new());
    let failed = other.start(
        &start_command("redact-missing", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    let serialized = serde_json::to_string(&failed).expect("failed json");
    assert!(serialized.contains("`absent-app`"), "{serialized}");
    assert!(!serialized.contains(&missing.display().to_string()), "{serialized}");
    assert!(!serialized.contains(&state_text), "{serialized}");
    assert!(!serialized.contains(&password), "{serialized}");

    host.stop(&stop_command("redact"), &mut link);
}

#[test]
fn orchestrator_disconnect_reports_degraded_and_reconnect_does_not_spawn_a_second_host() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "degraded", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let started = host.start(
        &start_command("degraded", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted);
    let pid = last_pid(&count);
    host.mark_degraded().expect("mark degraded");
    let state_file = host.state("degraded").expect("state").expect("degraded state");
    assert_eq!(state_file.state, OrchestratorNodeState::Degraded);
    assert_eq!(state_file.pid, Some(pid));
    assert!(process_alive(pid));

    let live = host.reconcile().expect("reconcile");
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].name, "degraded");
    assert_eq!(live[0].binding.surface, surface(SURFACE));
    host.mark_running("degraded").expect("mark running");
    assert_eq!(
        host.state("degraded").expect("state").expect("running").state,
        OrchestratorNodeState::Running
    );
    assert_eq!(pid_count(&count), 1);
    assert!(process_alive(pid));

    // A duplicate Start after the reconnect still reports the existing state and never
    // spawns a second process.
    let again = host.start(
        &start_command("degraded", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(again.accepted);
    assert_eq!(pid_count(&count), 1);
    assert_eq!(last_pid(&count), pid);

    host.stop(&stop_command("degraded"), &mut link);
}

#[test]
fn orchestrator_start_materializes_the_app_files_0600() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    AgentConfig::new("home-1", node(), state.clone(), "example.invalid")
        .write()
        .expect("agent config");
    let password = service_password();
    let (script, count) = fake_app(root.path(), "app-files", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let dir = OrchestratorHost::dir(&state, "app-files").expect("dir");
    // Delete one app file during the attach: `finish_start` must rewrite it once the surface
    // is bound, not only rely on the pre-start copy.
    let mut link = RecordingLink {
        remove_on_attach: Some(dir.join("AGENTS.md")),
        ..RecordingLink::default()
    };

    let result = host.start(
        &start_command("app-files", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");

    assert!(
        dir.join("AGENTS.md").is_file(),
        "finish_start did not refresh the app files after the attach"
    );
    assert_eq!(
        fs::metadata(&dir).expect("dir metadata").permissions().mode() & 0o777,
        0o700,
        "the orchestrator directory is private"
    );
    for name in ["AGENTS.md", "opencode.json", "orchestrator.json", "config.json"] {
        assert_private_file(&dir.join(name));
    }
    assert_eq!(
        fs::read_to_string(dir.join("AGENTS.md")).expect("instructions"),
        ORCHESTRATOR_LOCAL_INSTRUCTIONS,
        "AGENTS.md is exactly the local-surface template"
    );

    // The app's own environment points at the private dirs and at the directory opencode
    // reads its global config from; both files are readable there when the app starts.
    let env = fs::read_to_string(format!("{}.env", count.display())).expect("environment record");
    assert_eq!(
        env_value(&env, "XDG_STATE_HOME"),
        Some(dir.join(".opencode/state").display().to_string())
    );
    assert_eq!(
        env_value(&env, "XDG_CONFIG_HOME"),
        Some(dir.join(".opencode/config").display().to_string())
    );
    assert_eq!(env_value(&env, "OPENCODE_CONFIG_DIR"), Some(dir.display().to_string()));
    let app_config = PathBuf::from(env_value(&env, "OPENCODE_CONFIG_DIR").expect("config dir"));
    assert!(app_config.join("opencode.json").is_file());
    assert!(app_config.join("AGENTS.md").is_file());
    // The child process could read both files from the directory opencode loads its global
    // config and AGENTS.md from.
    assert_eq!(
        fs::read(format!("{}.seen-opencode.json", count.display())).expect("app read opencode.json"),
        fs::read(dir.join("opencode.json")).expect("opencode.json")
    );
    assert_eq!(
        fs::read(format!("{}.seen-agents.md", count.display())).expect("app read AGENTS.md"),
        fs::read(dir.join("AGENTS.md")).expect("AGENTS.md")
    );
    let cwd = fs::read_to_string(format!("{}.cwd", count.display())).expect("cwd record");
    assert_eq!(
        fs::canonicalize(cwd.trim()).expect("app cwd"),
        fs::canonicalize(&working).expect("project root")
    );

    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("orchestrator.json")).expect("record")).expect("record json");
    assert_eq!(record["name"], "app-files");
    assert_eq!(record["app"], "opencode");
    assert_eq!(record["project"], PROJECT);
    assert_eq!(record["session"], SESSION);
    assert_eq!(record["surface"], SURFACE);
    assert_eq!(record["node"], "mac-studio");
    for private in [
        "token",
        "password",
        "port",
        "pair",
        "command",
        "working_dir",
        "service_json",
    ] {
        assert!(record.get(private).is_none(), "orchestrator.json has {private}");
    }

    host.stop(&stop_command("app-files"), &mut link);
}

#[test]
fn orchestrator_agents_md_carries_the_local_surface_rules() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "agents-rules", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("agents-rules", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    let dir = OrchestratorHost::dir(&state, "agents-rules").expect("dir");
    let agents = fs::read_to_string(dir.join("AGENTS.md")).expect("instructions");

    for rule in [
        "local surface",
        "project-relative",
        "The home cannot see the Mac's local files.",
        "Call `session_resume` if the tool is available",
        "Ask before public actions",
        "Never read a secret",
        "Do not open a tunnel",
        "The agent is the transport",
        "Do not promise a StackSpirit tool call",
    ] {
        assert!(agents.contains(rule), "missing {rule:?}:\n{agents}");
    }
    for forbidden in ["tunnel_open", "tunnel_close", "will expose", "MCP tools are available"] {
        assert!(
            !agents.contains(forbidden),
            "AGENTS.md promises {forbidden:?}:\n{agents}"
        );
    }

    host.stop(&stop_command("agents-rules"), &mut link);
}

#[test]
fn orchestrator_opencode_json_names_the_socket_and_surface_without_a_token() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "opencode-config", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("opencode-config", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    let dir = OrchestratorHost::dir(&state, "opencode-config").expect("dir");
    let text = fs::read_to_string(dir.join("opencode.json")).expect("opencode config");
    let value: serde_json::Value = serde_json::from_str(&text).expect("opencode json");
    let server = &value["mcp"]["stackspirit"];
    assert_eq!(server["type"], "local");
    assert_eq!(server["enabled"], true);
    let command: Vec<String> = server["command"]
        .as_array()
        .expect("mcp command")
        .iter()
        .map(|value| value.as_str().expect("command string").to_owned())
        .collect();
    assert!(
        ["stackspirit", "stackspirit"].contains(&command[0].as_str()),
        "the MCP program is a bare engine name: {}",
        command[0]
    );
    assert_eq!(command[1], "mcp");
    let socket = state.join("agent.sock").display().to_string();
    assert_eq!(arg_after(&command, "--agent-socket"), socket.as_str());
    assert_eq!(arg_after(&command, "--surface"), SURFACE);
    let instructions = dir.join("AGENTS.md").display().to_string();
    assert_eq!(value["instructions"][0].as_str(), Some(instructions.as_str()));
    assert!(!text.contains("stackspirit_surf_"), "{text}");
    assert!(!text.to_ascii_lowercase().contains("token"), "{text}");
    assert!(!text.contains("--token-file"), "{text}");

    host.stop(&stop_command("opencode-config"), &mut link);
}

#[test]
fn orchestrator_app_files_never_land_in_the_project_checkout() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "checkout", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let before = directory_names(&working);

    let result = host.start(
        &start_command("checkout", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");

    assert_eq!(directory_names(&working), before, "the checkout was changed");
    for name in [
        "AGENTS.md",
        "opencode.json",
        "orchestrator.json",
        ".opencode",
        ".mcp.json",
    ] {
        assert!(!working.join(name).exists(), "{name} landed in the checkout");
    }
    assert!(!root.path().join("AGENTS.md").exists());
    assert!(!root.path().join("opencode.json").exists());

    host.stop(&stop_command("checkout"), &mut link);
}

#[test]
fn orchestrator_resume_refreshes_the_app_files_atomically() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "refresh", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let started = host.start(
        &start_command("refresh", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");
    let dir = OrchestratorHost::dir(&state, "refresh").expect("dir");
    let agents_path = dir.join("AGENTS.md");
    let first_inode = inode(&agents_path);
    let first_agents = fs::read_to_string(&agents_path).expect("instructions");
    let first_record: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("orchestrator.json")).expect("record")).expect("record json");
    assert_eq!(first_record["surface"], SURFACE);

    let pid = last_pid(&count);
    let stopped = host.stop(&stop_command("refresh"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    wait_until(|| !process_alive(pid));

    // Stale app files must be replaced, a wider mode tightened and a missing file recreated.
    fs::write(&agents_path, "stale\n").expect("stale instructions");
    fs::set_permissions(&agents_path, fs::Permissions::from_mode(0o644)).expect("stale mode");
    fs::remove_file(dir.join("opencode.json")).expect("remove opencode config");
    fs::write(dir.join("orchestrator.json"), "{}").expect("stale record");
    // Keep the stale inode open across the resume. A resume rewrites this file more than
    // once through temporary files, and the kernel may hand a just-freed inode number to
    // the next temporary file; without a live reference the final inode could cycle back
    // to `first_inode` even though every write was a rename. Holding the handle keeps the
    // old inode allocated, so an in-place rewrite would still show `first_inode` below.
    let stale = fs::File::open(&agents_path).expect("hold the stale instructions");
    assert_eq!(
        inode(&agents_path),
        first_inode,
        "the stale write kept the original inode"
    );
    bind(&state, "refresh", SURFACE_TWO, SESSION_TWO, &working, &script, &count);

    let resumed = host.start(&resume_command("refresh"), None, &mut link);
    assert!(resumed.accepted, "{resumed:?}");
    assert_eq!(
        fs::read_to_string(&agents_path).expect("refreshed instructions"),
        first_agents,
        "the resume restored the local template"
    );
    assert_ne!(
        inode(&agents_path),
        first_inode,
        "the refresh replaces the file atomically"
    );
    drop(stale);
    for name in ["AGENTS.md", "opencode.json", "orchestrator.json"] {
        assert_private_file(&dir.join(name));
    }
    let opencode: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("opencode.json")).expect("opencode config")).expect("opencode json");
    let command: Vec<String> = opencode["mcp"]["stackspirit"]["command"]
        .as_array()
        .expect("mcp command")
        .iter()
        .map(|value| value.as_str().expect("command string").to_owned())
        .collect();
    assert_eq!(arg_after(&command, "--surface"), SURFACE_TWO);
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("orchestrator.json")).expect("record")).expect("record json");
    assert_eq!(record["surface"], SURFACE_TWO);
    assert_eq!(record["session"], SESSION_TWO);
    assert!(
        directory_names(&dir).iter().all(|name| !name.starts_with(".tmp-")),
        "a temporary file was left behind"
    );

    host.stop(&stop_command("refresh"), &mut link);
}

#[test]
fn orchestrator_app_files_never_contain_a_secret_or_pair_link() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let token = format!("stackspirit_surf_{}", "T".repeat(43));
    let token_path = AgentConfig::surface_token_path(&state, &surface(SURFACE));
    fs::write(&token_path, &token).expect("surface token");
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).expect("token mode");
    let password = service_password();
    let (script, count) = fake_app(root.path(), "secrets", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("secrets", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    let dir = OrchestratorHost::dir(&state, "secrets").expect("dir");
    for name in ["AGENTS.md", "opencode.json", "orchestrator.json"] {
        let text = fs::read_to_string(dir.join(name)).expect(name);
        for secret in [
            password.as_str(),
            token.as_str(),
            "stackspirit_surf_",
            "54321",
            "127.0.0.1",
        ] {
            assert!(!text.contains(secret), "{name} contains {secret:?}:\n{text}");
        }
        for link in ["pair=", "stackspirit://", "wss://"] {
            assert!(!text.contains(link), "{name} contains a pair link:\n{text}");
        }
    }
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("orchestrator.json")).expect("record")).expect("record json");
    for private in ["token", "token_file", "password", "port", "pair", "pair_link", "url"] {
        assert!(record.get(private).is_none(), "orchestrator.json has {private}");
    }
    let record_text = fs::read_to_string(dir.join("orchestrator.json")).expect("record text");
    assert!(!record_text.contains(&state.display().to_string()), "{record_text}");
    assert!(!record_text.contains(&working.display().to_string()), "{record_text}");

    // opencode.json may name the agent socket and the local AGENTS.md, but no other absolute
    // path: both live below the agent state directory.
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("opencode.json")).expect("opencode config")).expect("opencode json");
    let command = value["mcp"]["stackspirit"]["command"].as_array().expect("mcp command");
    for arg in command.iter().filter_map(|value| value.as_str()) {
        if arg.starts_with('/') {
            assert!(Path::new(arg).starts_with(&state), "external path {arg}");
        }
    }
    let instructions = value["instructions"][0].as_str().expect("instructions");
    assert!(
        Path::new(instructions).starts_with(&state),
        "external path {instructions}"
    );

    host.stop(&stop_command("secrets"), &mut link);
}

#[test]
fn names_are_checked_before_any_path_is_built() {
    for name in ["", ".", "..", "../escape", "/tmp/escape", "a/b", "a\\b"] {
        assert!(validate_name(name).is_err(), "{name:?}");
    }
    let result = OrchestratorHost::new(std::env::temp_dir()).prepare_start(
        &OrchestratorCommand::Start {
            request_id: "req".to_owned(),
            name: "../escape".to_owned(),
            app: OrchestratorApp::Opencode,
            project: None,
        },
        None,
    );
    match result {
        stackspirit_agent::PrepareOutcome::Failed(result) => {
            assert_eq!(result.error.expect("error").code, "invalid_name")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[derive(Debug, Clone, Copy)]
struct FixedClock(Timestamp);

impl AgentClock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }

    fn sleep(&self, _duration: Duration) {}
}

#[derive(Default)]
struct FakeState {
    connections: usize,
    received: Vec<AgentFrame>,
    /// Orchestrator files read at each `OrchestratorResult`, before the run revokes.
    snapshots: Vec<Vec<(String, Vec<u8>)>>,
}

type BeforeSend = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct FakeHome {
    shared: Arc<Mutex<FakeState>>,
    commands: Vec<OrchestratorCommand>,
    pre_send: Vec<Option<BeforeSend>>,
    snapshot_dir: Option<PathBuf>,
    clock: FixedClock,
}

impl FakeHome {
    fn new(command: OrchestratorCommand) -> Self {
        Self::with_commands(None, vec![command])
    }

    /// Queues every command and snapshots the local host files on each result.
    fn with_commands(snapshot_dir: Option<PathBuf>, commands: Vec<OrchestratorCommand>) -> Self {
        assert!(!commands.is_empty(), "a fake home needs at least one command");
        let pre_send = vec![None; commands.len()];
        Self {
            shared: Arc::new(Mutex::new(FakeState::default())),
            commands,
            pre_send,
            snapshot_dir,
            clock: FixedClock(Timestamp::parse("2026-11-14T10:00:00Z").expect("timestamp")),
        }
    }

    /// Runs `action` before the command at `index` is delivered.
    fn before(mut self, index: usize, action: impl Fn() + Send + Sync + 'static) -> Self {
        self.pre_send[index] = Some(Arc::new(action));
        self
    }

    fn frames(&self) -> Vec<AgentFrame> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .received
            .clone()
    }

    fn snapshots(&self) -> Vec<Vec<(String, Vec<u8>)>> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshots
            .clone()
    }
}

/// Reads the private orchestrator files at one result boundary.
fn snapshot_orchestrators(state: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    let Ok(entries) = fs::read_dir(state.join("orchestrators")) else {
        return files;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for file in ["config.json", "orchestrator.json", "host.json"] {
            if let Ok(bytes) = fs::read(dir.join(file)) {
                files.push((format!("{name}/{file}"), bytes));
            }
        }
    }
    files
}

impl Transport for FakeHome {
    fn open(&mut self) -> Result<Box<dyn FrameStream>, AgentError> {
        let mut state = self.shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let connection = state.connections;
        state.connections += 1;
        drop(state);
        Ok(Box::new(FakeStream {
            shared: Arc::clone(&self.shared),
            commands: self.commands.iter().cloned().collect(),
            pre_send: self.pre_send.clone(),
            expected: self.commands.len(),
            sent: 0,
            snapshot_dir: self.snapshot_dir.clone(),
            results: 0,
            clock: self.clock,
            connection,
            outbound: VecDeque::new(),
        }))
    }
}

struct FakeStream {
    shared: Arc<Mutex<FakeState>>,
    commands: VecDeque<OrchestratorCommand>,
    pre_send: Vec<Option<BeforeSend>>,
    expected: usize,
    sent: usize,
    snapshot_dir: Option<PathBuf>,
    results: usize,
    clock: FixedClock,
    connection: usize,
    outbound: VecDeque<AgentFrame>,
}

impl FrameStream for FakeStream {
    fn recv(&mut self, _timeout: Option<Duration>) -> Result<FrameRead, AgentError> {
        if let Some(frame) = self.outbound.pop_front() {
            return Ok(FrameRead::Frame(frame));
        }
        // The home sends the next command only after the result of the previous one.
        if self.sent <= self.results
            && let Some(command) = self.commands.pop_front()
        {
            if let Some(Some(action)) = self.pre_send.get(self.sent) {
                let action = Arc::clone(action);
                action();
            }
            self.sent += 1;
            self.outbound.push_back(AgentFrame::OrchestratorCommand(command));
            self.outbound.push_back(AgentFrame::Ping);
            return Ok(FrameRead::Frame(self.outbound.pop_front().expect("the queued command")));
        }
        Ok(FrameRead::Timeout)
    }

    fn send(&mut self, frame: &AgentFrame) -> Result<(), AgentError> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .received
            .push(frame.clone());
        match frame {
            AgentFrame::AgentHello { .. } => self.outbound.push_back(AgentFrame::HomeChallenge {
                nonce: format!("nonce-{}", self.connection),
                home_id: "home-1".to_owned(),
                connection_id: format!("connection-{}", self.connection),
                server_time: self.clock.now(),
                heartbeat_secs: 10,
                max_frame_bytes: 1024 * 1024,
            }),
            AgentFrame::AgentAuth { .. } => self.outbound.push_back(AgentFrame::HomeWelcome {
                protocol: AGENT_PROTOCOL.to_owned(),
                home_id: "home-1".to_owned(),
                node: node(),
                connection_id: format!("connection-{}", self.connection),
            }),
            AgentFrame::OrchestratorResult(_) => {
                self.results += 1;
                if let Some(dir) = self.snapshot_dir.as_ref() {
                    let snapshot = snapshot_orchestrators(dir);
                    self.shared
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .snapshots
                        .push(snapshot);
                }
                if self.results >= self.expected {
                    self.outbound.push_back(AgentFrame::Revoked {
                        reason: "test complete".to_owned(),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn connection_host_config(
    state: &Path,
    name: &str,
    script: &Path,
    count: &Path,
    _password: &str,
) -> OrchestratorConfig {
    let dir = OrchestratorHost::dir(state, name).expect("dir");
    OrchestratorConfig {
        name: name.to_owned(),
        app: OrchestratorApp::Opencode,
        project: Some(project()),
        session: Some(session(SESSION_THREE)),
        surface: Some(surface(SURFACE_THREE)),
        command: Some(script.display().to_string()),
        args: vec![count.display().to_string()],
        working_dir: Some(dir.display().to_string()),
        service_json: Some(dir.join(".opencode/state/opencode/service.json").display().to_string()),
    }
}

#[test]
fn orchestrator_connection_result_is_correlated_and_revoke_cleans_the_host() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE_THREE), &session(SESSION_THREE));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "connection", &password);
    write_config(
        &state,
        &connection_host_config(&state, "connection", &script, &count, &password),
    );
    let command = start_command("connection", OrchestratorApp::Opencode);
    let request_id = command.request_id().to_owned();
    let home = FakeHome::new(command);

    let key = NodeKey::generate(&state).expect("node key");
    let config = AgentConfig::new("home-1", node(), state.clone(), "example.invalid");
    let mut client = AgentClient::new(
        state.clone(),
        key,
        config,
        Box::new(home.clone()),
        Arc::new(FixedClock(Timestamp::parse("2026-11-14T10:00:00Z").expect("timestamp"))),
    );
    let outcome = client.run(&RunOptions::new(AgentRole::Surface)).expect("run outcome");
    assert!(matches!(outcome, RunOutcome::Revoked { .. }), "{outcome:?}");

    let frames = home.frames();
    let results: Vec<_> = frames
        .iter()
        .filter_map(|frame| match frame {
            AgentFrame::OrchestratorResult(result) => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "{frames:?}");
    assert_eq!(results[0].request_id, request_id);
    assert!(results[0].accepted);
    assert_eq!(results[0].state, OrchestratorNodeState::Running);
    assert!(
        frames.iter().any(|frame| matches!(frame, AgentFrame::Pong)),
        "the ping is answered while the start is in flight: {frames:?}"
    );
    assert!(
        frames.iter().any(
            |frame| matches!(frame, AgentFrame::SurfaceAttach(attach) if attach.surface == surface(SURFACE_THREE))
        ),
        "the surface is attached: {frames:?}"
    );

    assert_eq!(pid_count(&count), 1);
    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));
    assert!(
        fs::metadata(OrchestratorHost::dir(&state, "connection").expect("dir")).is_err(),
        "revoke removes the private orchestrator directory"
    );
    let serialized = serde_json::to_string(&results[0]).expect("result json");
    assert!(!serialized.contains(&state.display().to_string()));
    assert!(!serialized.contains(&password));
    assert!(!serialized.contains("54321"));
    let _ = working;
}

/// Writes the local settings an earlier placement left behind.
fn move_host_config(
    state: &Path,
    name: &str,
    script: &Path,
    count: &Path,
    app: OrchestratorApp,
    session_id: Option<SessionId>,
    surface_id: Option<SurfaceId>,
) -> OrchestratorConfig {
    let dir = OrchestratorHost::dir(state, name).expect("dir");
    OrchestratorConfig {
        name: name.to_owned(),
        app,
        project: Some(project()),
        session: session_id,
        surface: surface_id,
        command: Some(script.display().to_string()),
        args: vec![count.display().to_string()],
        working_dir: Some(dir.display().to_string()),
        service_json: Some(dir.join(".opencode/state/opencode/service.json").display().to_string()),
    }
}

/// Runs one fake home connection to completion and returns its recording.
fn run_fake_home(state: &Path, home: FakeHome) -> FakeHome {
    let key = NodeKey::generate(state).expect("node key");
    let config = AgentConfig::new("home-1", node(), state.to_path_buf(), "example.invalid");
    let mut client = AgentClient::new(
        state.to_path_buf(),
        key,
        config,
        Box::new(home.clone()),
        Arc::new(FixedClock(Timestamp::parse("2026-11-14T10:00:00Z").expect("timestamp"))),
    );
    let outcome = client.run(&RunOptions::new(AgentRole::Surface)).expect("run outcome");
    assert!(matches!(outcome, RunOutcome::Revoked { .. }), "{outcome:?}");
    home
}

fn orchestrator_results(frames: &[AgentFrame]) -> Vec<stackspirit_protocol::OrchestratorResult> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            AgentFrame::OrchestratorResult(result) => Some(result.clone()),
            _ => None,
        })
        .collect()
}

fn snapshot_json(snapshot: &[(String, Vec<u8>)], key: &str) -> serde_json::Value {
    let (_, bytes) = snapshot
        .iter()
        .find(|(name, _)| name == key)
        .unwrap_or_else(|| panic!("{key} is missing from the snapshot"));
    serde_json::from_slice(bytes).expect("snapshot json")
}

fn snapshot_has(snapshot: &[(String, Vec<u8>)], key: &str) -> bool {
    snapshot.iter().any(|(name, _)| name == key)
}

#[test]
fn agent_orchestrator_move_preserves_the_home_session_id() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    // The home paired this node's surface for the orchestrator's exact session before
    // the move; the landed `Start` command carries the name/app/project only.
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-session", &password);
    // A previous placement left a local config naming the same surface but an old
    // session. The home-issued pairing file, not the stale config, is authoritative.
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-session",
            &script,
            &count,
            OrchestratorApp::Opencode,
            Some(session(SESSION_TWO)),
            Some(surface(SURFACE)),
        ),
    );
    let host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(5))
        .with_stop_grace(Duration::from_millis(300));
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("move-session", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    assert_eq!(result.state, OrchestratorNodeState::Running);
    assert_eq!(link.attached.len(), 1);
    assert_eq!(link.attached[0].session, session(SESSION));
    assert_eq!(link.attached[0].surface, surface(SURFACE));

    let config = host
        .config("move-session")
        .expect("config read")
        .expect("config exists");
    assert_eq!(config.session, Some(session(SESSION)));
    assert_eq!(config.surface, Some(surface(SURFACE)));
    let dir = OrchestratorHost::dir(&state, "move-session").expect("dir");
    let record = snapshot_json(
        &[(
            "orchestrator.json".to_owned(),
            fs::read(dir.join("orchestrator.json")).expect("record"),
        )],
        "orchestrator.json",
    );
    assert_eq!(record["session"], SESSION);
    assert_eq!(record["surface"], SURFACE);
    let host_state = host.state("move-session").expect("state read").expect("host state");
    assert_eq!(host_state.session, Some(session(SESSION)));
    assert_eq!(host_state.surface, Some(surface(SURFACE)));
    assert_eq!(host_state.state, OrchestratorNodeState::Running);
    assert_eq!(pid_count(&count), 1, "the move started exactly one host");

    // No locally minted id: the config, app record and host state all carry the one id.
    let serialized = serde_json::to_string(&config).expect("config json");
    assert_eq!(serialized.matches(SESSION).count(), 1, "{serialized}");
    assert!(
        !serialized.contains(SESSION_TWO),
        "the move did not invent or reuse another session: {serialized}"
    );

    host.stop(&stop_command("move-session"), &mut link);
}

#[test]
fn agent_orchestrator_move_overwrites_a_stale_local_binding() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-stale", &password);
    // A previous placement left a dead surface and a config naming it. The home paired
    // this node's surface for the orchestrator's session; that pairing is authoritative.
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    revoke_binding(&state, &surface(SURFACE_TWO));
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-stale",
            &script,
            &count,
            OrchestratorApp::Opencode,
            Some(session(SESSION_TWO)),
            Some(surface(SURFACE_TWO)),
        ),
    );
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    let result = host.start(
        &start_command("move-stale", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(result.accepted, "{result:?}");
    assert_eq!(link.attached.len(), 1);
    assert_eq!(link.attached[0].session, session(SESSION));
    assert_eq!(link.attached[0].surface, surface(SURFACE));
    assert!(
        !link
            .attached
            .iter()
            .any(|binding| binding.session == session(SESSION_TWO)),
        "the dead pairing was never started: {:?}",
        link.attached
    );

    let config = host.config("move-stale").expect("config read").expect("config exists");
    assert_eq!(config.session, Some(session(SESSION)));
    assert_eq!(config.surface, Some(surface(SURFACE)));
    let dir = OrchestratorHost::dir(&state, "move-stale").expect("dir");
    let record = snapshot_json(
        &[(
            "orchestrator.json".to_owned(),
            fs::read(dir.join("orchestrator.json")).expect("record"),
        )],
        "orchestrator.json",
    );
    assert_eq!(record["session"], SESSION);
    assert_eq!(record["surface"], SURFACE);
    let host_state = host.state("move-stale").expect("state read").expect("host state");
    assert_eq!(host_state.session, Some(session(SESSION)));
    assert_eq!(host_state.surface, Some(surface(SURFACE)));
    assert_eq!(pid_count(&count), 1);
    // The dead surface file is kept for inspection; it is never selected again.
    let stale = fs::read_to_string(state.join("surfaces").join(SURFACE_TWO).join("session")).expect("stale binding");
    assert_eq!(stale.trim(), SESSION_TWO);

    host.stop(&stop_command("move-stale"), &mut link);
}

#[test]
fn agent_orchestrator_move_stops_the_old_host_before_starting() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-old", &password);
    // The old placement is live on this node under the previous pairing.
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-old",
            &script,
            &count,
            OrchestratorApp::Chat,
            Some(session(SESSION_TWO)),
            Some(surface(SURFACE_TWO)),
        ),
    );
    let old_host = OrchestratorHost::new(&state)
        .with_startup(Duration::from_secs(5))
        .with_stop_grace(Duration::from_millis(300));
    let mut old_link = RecordingLink::default();
    let old = old_host.start(
        &start_command("move-old", OrchestratorApp::Chat),
        Some(&working),
        &mut old_link,
    );
    assert!(old.accepted, "{old:?}");
    let old_pid = last_pid(&count);
    assert!(process_alive(old_pid));

    // The home paired the target surface for the session and the previous pairing died.
    revoke_binding(&state, &surface(SURFACE_TWO));
    write_binding(&state, &surface(SURFACE), &session(SESSION));

    let home = FakeHome::with_commands(
        Some(state.clone()),
        vec![start_command("move-old", OrchestratorApp::Chat)],
    );
    let home = run_fake_home(&state, home);
    let frames = home.frames();
    let results = orchestrator_results(&frames);
    assert_eq!(results.len(), 1, "{frames:?}");
    assert!(results[0].accepted, "{results:?}");
    assert_eq!(results[0].state, OrchestratorNodeState::Running);

    let attach_old = frames
        .iter()
        .position(|frame| matches!(frame, AgentFrame::SurfaceAttach(attach) if attach.session == session(SESSION_TWO)))
        .unwrap_or_else(|| panic!("the reattached old surface is missing: {frames:?}"));
    let detach_old = frames
        .iter()
        .position(|frame| matches!(frame, AgentFrame::SurfaceDetach(detach) if detach.session == session(SESSION_TWO)))
        .unwrap_or_else(|| panic!("the old surface was not detached: {frames:?}"));
    let attach_new = frames
        .iter()
        .position(|frame| matches!(frame, AgentFrame::SurfaceAttach(attach) if attach.session == session(SESSION)))
        .unwrap_or_else(|| panic!("the new surface was not attached: {frames:?}"));
    assert!(
        attach_old < detach_old && detach_old < attach_new,
        "the old host must detach before the new host starts: {frames:?}"
    );

    let pid = last_pid(&count);
    assert_ne!(pid, old_pid);
    assert_eq!(pid_count(&count), 2, "one old and one new process were spawned");
    wait_until(|| !process_alive(old_pid));
    let snapshot = home.snapshots().pop().expect("result snapshot");
    let host_state = snapshot_json(&snapshot, "move-old/host.json");
    assert_eq!(host_state["pid"], pid);
    assert_eq!(host_state["session"], SESSION);
    assert_eq!(host_state["state"], "running");
    let config = snapshot_json(&snapshot, "move-old/config.json");
    assert_eq!(config["session"], SESSION);
    assert_eq!(config["surface"], SURFACE);
    wait_until(|| !process_alive(pid));
}

#[test]
fn agent_orchestrator_move_is_idempotent_and_refuses_a_different_session() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-idem", &password);
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_config(
        &state,
        &move_host_config(&state, "move-idem", &script, &count, OrchestratorApp::Chat, None, None),
    );
    let hook_state = state.clone();
    let home = FakeHome::with_commands(
        Some(state.clone()),
        vec![
            start_command("move-idem", OrchestratorApp::Chat),
            start_command("move-idem", OrchestratorApp::Chat),
            resume_command("move-idem"),
        ],
    )
    .before(2, move || {
        // The owner re-paired the node for another session while the old host was live.
        revoke_binding(&hook_state, &surface(SURFACE));
        write_binding(&hook_state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    });
    let home = run_fake_home(&state, home);
    let frames = home.frames();
    let results = orchestrator_results(&frames);
    assert_eq!(results.len(), 3, "{frames:?}");
    assert!(results[0].accepted, "{results:?}");
    assert_eq!(results[0].state, OrchestratorNodeState::Running);
    assert!(results[1].accepted, "{results:?}");
    assert_eq!(results[1].state, OrchestratorNodeState::Running);
    assert!(
        results[1]
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("already running")),
        "a duplicate reports the live host: {results:?}"
    );
    assert!(!results[2].accepted, "{results:?}");
    assert_eq!(results[2].state, OrchestratorNodeState::Running);
    assert_eq!(
        results[2].error.as_ref().map(|error| error.code.as_str()),
        Some("session_conflict")
    );
    assert_eq!(pid_count(&count), 1, "the duplicate and the refusal spawned nothing");
    let attaches = frames
        .iter()
        .filter(|frame| matches!(frame, AgentFrame::SurfaceAttach(_)))
        .count();
    assert_eq!(attaches, 1, "the live host was attached exactly once: {frames:?}");
    assert!(
        !frames.iter().any(|frame| matches!(frame, AgentFrame::SurfaceDetach(_))),
        "the refused resume left the live host attached: {frames:?}"
    );

    let snapshots = home.snapshots();
    let refused = snapshots.last().expect("refusal snapshot");
    let host_state = snapshot_json(refused, "move-idem/host.json");
    assert_eq!(
        host_state["state"], "running",
        "the refused resume kept the host running"
    );
    assert_eq!(host_state["session"], SESSION);
    let config = snapshot_json(refused, "move-idem/config.json");
    assert_eq!(
        config["session"], SESSION,
        "the refused resume did not rebind the config"
    );

    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));
}

#[test]
fn agent_orchestrator_move_never_returns_a_secret_path_or_port() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-redact", &password);
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-redact",
            &script,
            &count,
            OrchestratorApp::Chat,
            None,
            None,
        ),
    );
    let home = FakeHome::with_commands(
        Some(state.clone()),
        vec![start_command("move-redact", OrchestratorApp::Chat)],
    );
    let home = run_fake_home(&state, home);
    let frames = home.frames();
    let results = orchestrator_results(&frames);
    assert_eq!(results.len(), 1, "{frames:?}");
    assert!(results[0].accepted, "{results:?}");

    let state_text = state.display().to_string();
    let serialized = serde_json::to_string(&results[0]).expect("result json");
    for text in [&serialized, &format!("{results:?}")] {
        assert!(!text.contains(&password), "{text}");
        assert!(!text.contains("54321"), "{text}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains(&state_text), "{text}");
    }
    let snapshot = home.snapshots().pop().expect("result snapshot");
    let host_state = snapshot
        .iter()
        .find(|(name, _)| name == "move-redact/host.json")
        .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
        .expect("host state");
    assert!(!host_state.contains(&password), "{host_state}");
    assert!(!host_state.contains("54321"), "{host_state}");
    assert!(!host_state.contains("127.0.0.1"), "{host_state}");
    assert!(!host_state.contains(&state_text), "{host_state}");
    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));
}

#[test]
fn agent_orchestrator_move_requires_a_paired_surface() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let password = service_password();
    let (script, count) = fake_app(root.path(), "move-missing", &password);
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-missing",
            &script,
            &count,
            OrchestratorApp::Chat,
            None,
            None,
        ),
    );
    let home = FakeHome::with_commands(
        Some(state.clone()),
        vec![start_command("move-missing", OrchestratorApp::Chat)],
    );
    let home = run_fake_home(&state, home);
    let results = orchestrator_results(&home.frames());
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(!results[0].accepted, "{results:?}");
    assert_eq!(
        results[0].error.as_ref().map(|error| error.code.as_str()),
        Some("surface_missing")
    );
    assert_eq!(pid_count(&count), 0, "no host was started without a pairing");
    assert!(
        !snapshot_has(&home.snapshots()[0], "move-missing/host.json"),
        "a refused start leaves no host state"
    );

    // Two paired surfaces and a recorded one: the start binds the recorded surface.
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let (script, count) = fake_app(root.path(), "move-recorded", &password);
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-recorded",
            &script,
            &count,
            OrchestratorApp::Chat,
            Some(session(SESSION)),
            Some(surface(SURFACE)),
        ),
    );
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    std::thread::sleep(std::time::Duration::from_millis(50));
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    let home = FakeHome::with_commands(Some(state.clone()), vec![resume_command("move-recorded")]);
    let home = run_fake_home(&state, home);
    let results = orchestrator_results(&home.frames());
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].accepted, "{results:?}");
    let snapshots = home.snapshots();
    let started = snapshots.last().expect("resume snapshot");
    let host_state = snapshot_json(started, "move-recorded/host.json");
    assert_eq!(
        host_state["session"], SESSION,
        "the recorded surface wins over the newer one"
    );
    assert_eq!(snapshot_json(started, "move-recorded/config.json")["surface"], SURFACE);
    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));

    // No recorded surface and two of the right kind: typed ambiguity, nothing started.
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let (script, count) = fake_app(root.path(), "move-ambiguous", &password);
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-ambiguous",
            &script,
            &count,
            OrchestratorApp::Chat,
            None,
            None,
        ),
    );
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    for id in [SURFACE, SURFACE_TWO] {
        fs::write(state.join("surfaces").join(id).join("app"), "chat").expect("app kind");
    }
    let home = FakeHome::with_commands(Some(state.clone()), vec![resume_command("move-ambiguous")]);
    let home = run_fake_home(&state, home);
    let results = orchestrator_results(&home.frames());
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(!results[0].accepted, "{results:?}");
    let error = results[0].error.as_ref().expect("typed error");
    assert_eq!(error.code, "surface_ambiguous");
    assert!(
        error.message.contains(SURFACE) && error.message.contains(SURFACE_TWO),
        "{}",
        error.message
    );
    assert!(
        error
            .message
            .contains("stackspirit agent orchestrator set-surface move-ambiguous <surface-id>"),
        "{}",
        error.message
    );
    assert_eq!(pid_count(&count), 0, "an ambiguous resume starts nothing");

    // `set-surface` records one paired surface, after which resume binds it. (The fake home
    // ends with a revoke that wipes the local state, so the same setup is written again.)
    write_config(
        &state,
        &move_host_config(
            &state,
            "move-ambiguous",
            &script,
            &count,
            OrchestratorApp::Chat,
            None,
            None,
        ),
    );
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    let host = OrchestratorHost::new(&state);
    host.set_surface("move-ambiguous", &surface(SURFACE_TWO))
        .expect("set surface");
    let home = FakeHome::with_commands(Some(state.clone()), vec![resume_command("move-ambiguous")]);
    let home = run_fake_home(&state, home);
    let results = orchestrator_results(&home.frames());
    assert!(results[0].accepted, "{results:?}");
    let snapshots = home.snapshots();
    let started = snapshots.last().expect("resume snapshot");
    assert_eq!(
        snapshot_json(started, "move-ambiguous/config.json")["surface"],
        SURFACE_TWO
    );
    assert_eq!(
        snapshot_json(started, "move-ambiguous/host.json")["session"],
        SESSION_TWO
    );
    let pid = last_pid(&count);
    wait_until(|| !process_alive(pid));
}

#[test]
fn set_surface_rejects_an_unpaired_id_and_accepts_a_paired_one_without_starting_anything() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let (script, count) = fake_app(root.path(), "pick", "pw");
    write_config(
        &state,
        &move_host_config(&state, "pick", &script, &count, OrchestratorApp::Opencode, None, None),
    );
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let host = OrchestratorHost::new(&state);
    let error = host.set_surface("pick", &surface(SURFACE_TWO)).unwrap_err();
    assert_eq!(error.code, "surface_not_paired");
    assert_eq!(host.config("pick").unwrap().unwrap().surface, None);
    // A revoked surface is not paired either.
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    write_surface_state(&state.join("surfaces").join(SURFACE_TWO), "revoked");
    assert_eq!(
        host.set_surface("pick", &surface(SURFACE_TWO)).unwrap_err().code,
        "surface_not_paired"
    );
    let binding = host.set_surface("pick", &surface(SURFACE)).expect("paired surface");
    assert_eq!(binding.session, session(SESSION));
    let config = host.config("pick").unwrap().unwrap();
    assert_eq!(config.surface, Some(surface(SURFACE)));
    assert_eq!(config.session, Some(session(SESSION)));
    assert_eq!(pid_count(&count), 0, "set-surface never starts the app");
}

/// Writes one 0600 app service file at `path`.
fn write_service_file(path: &Path, url: &str, port: u16, password: &str, native_session_id: Option<&str>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("service dir");
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).expect("service dir mode");
    }
    let mut value = serde_json::json!({
        "version": "2.0.28",
        "url": url,
        "port": port,
        "pid": std::process::id(),
        "password": password,
    });
    if let Some(native_session_id) = native_session_id {
        value["native_session_id"] = serde_json::Value::String(native_session_id.to_owned());
    }
    fs::write(path, serde_json::to_vec(&value).expect("service json")).expect("service file");
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("service mode");
}

/// Writes the private hint the bridge leaves beside `host.json`.
fn write_native_session_hint(state: &Path, name: &str, native_session_id: &str) -> PathBuf {
    let path = OrchestratorHost::native_session_path(state, name).expect("native session path");
    let value = serde_json::json!({ "native_session_id": native_session_id });
    fs::write(&path, serde_json::to_vec(&value).expect("native session json")).expect("native session hint");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("native session mode");
    path
}

#[test]
fn agent_orchestrator_endpoint_reads_a_live_0600_service_file() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "endpoint-live", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command("endpoint-live", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");

    let endpoint = host.endpoint("endpoint-live").expect("live endpoint");
    assert_eq!(endpoint.name, "endpoint-live");
    assert_eq!(endpoint.app, OrchestratorApp::Opencode);
    assert_eq!(endpoint.session_id, session(SESSION));
    assert_eq!(endpoint.location, OrchestratorLocation::Node);
    assert!(
        endpoint.node.is_none(),
        "an unenrolled agent records no node name: {endpoint:?}"
    );
    assert_eq!(endpoint.state, OrchestratorNodeState::Running);
    assert_eq!(endpoint.url.as_deref(), Some("http://127.0.0.1:54321"));
    assert!(
        endpoint.owner.is_none(),
        "no agent socket answers, so no owner is invented: {endpoint:?}"
    );
    assert_eq!(endpoint.access, stackspirit_protocol::EndpointAccess::ReadOnly);
    assert!(
        endpoint.native_session_id.is_none(),
        "the agent does not learn the desktop app's native session id"
    );
    let auth = endpoint.auth.as_ref().expect("live local auth");
    assert_eq!(auth.header, "Authorization");
    assert_eq!(auth.scheme, "Basic");
    assert_eq!(auth.username, "opencode");
    assert_eq!(auth.password, password);
    assert!(
        serde_json::to_string(&endpoint)
            .expect("endpoint JSON")
            .contains(&password),
        "the explicit endpoint document carries the password"
    );
    assert!(
        !format!("{endpoint:?}").contains(&password),
        "Debug redacts the password"
    );

    let stopped = host.stop(&stop_command("endpoint-live"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    let endpoint = host.endpoint("endpoint-live").expect("stopped endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Stopped);
    assert!(endpoint.url.is_none(), "a stopped host has no url");
    assert!(endpoint.auth.is_none(), "a stopped host has no auth");
}

#[test]
fn agent_orchestrator_endpoint_reports_the_persisted_native_session_id() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "endpoint-native", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command("endpoint-native", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");

    let endpoint = host.endpoint("endpoint-native").expect("live endpoint");
    assert!(
        endpoint.native_session_id.is_none(),
        "the app service file names no session and no hint exists yet"
    );

    let hint = write_native_session_hint(&state, "endpoint-native", "ses_bridge_first");
    assert_private_file(&hint);
    let endpoint = host.endpoint("endpoint-native").expect("endpoint with a hint");
    assert_eq!(endpoint.native_session_id.as_deref(), Some("ses_bridge_first"));
    assert_eq!(endpoint.url.as_deref(), Some("http://127.0.0.1:54321"));

    // A re-created app session replaces the hint; the endpoint reads the latest state.
    write_native_session_hint(&state, "endpoint-native", "ses_bridge_second");
    let endpoint = host
        .endpoint("endpoint-native")
        .expect("endpoint after a re-created session");
    assert_eq!(endpoint.native_session_id.as_deref(), Some("ses_bridge_second"));
    let hint_text = fs::read_to_string(&hint).expect("hint text");
    assert!(
        !hint_text.contains(&password),
        "the hint carries no service password: {hint_text}"
    );
    assert!(
        !hint_text.contains("http"),
        "the hint carries no service URL: {hint_text}"
    );
    assert!(
        !hint_text.contains("127.0.0.1"),
        "the hint carries no service port: {hint_text}"
    );

    // The app's own service file wins over the bridge hint.
    let config = host
        .config("endpoint-native")
        .expect("local config")
        .expect("materialized config");
    let service_json = PathBuf::from(config.service_json.expect("service path"));
    write_service_file(
        &service_json,
        "http://127.0.0.1:54321",
        54321,
        &password,
        Some("ses_service_file"),
    );
    let endpoint = host.endpoint("endpoint-native").expect("service-file endpoint");
    assert_eq!(endpoint.native_session_id.as_deref(), Some("ses_service_file"));

    let stopped = host.stop(&stop_command("endpoint-native"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    assert!(
        !hint.exists(),
        "stopping the orchestrator clears the native session hint"
    );
    let endpoint = host.endpoint("endpoint-native").expect("stopped endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Stopped);
    assert!(endpoint.url.is_none());
    assert!(endpoint.native_session_id.is_none());
    assert!(endpoint.auth.is_none());
}

#[test]
fn agent_orchestrator_endpoint_stopped_and_unknown_are_metadata_only() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let dir = OrchestratorHost::dir(&state, "stopped").expect("dir");
    let service_json = dir.join(".opencode/state/opencode/service.json");
    write_config(
        &state,
        &OrchestratorConfig {
            name: "stopped".to_owned(),
            app: OrchestratorApp::Opencode,
            project: None,
            session: Some(session(SESSION)),
            surface: Some(surface(SURFACE)),
            command: None,
            args: Vec::new(),
            working_dir: Some(dir.display().to_string()),
            service_json: Some(service_json.display().to_string()),
        },
    );
    // A stale service file from an earlier run must not become an endpoint.
    let stale = service_password();
    write_service_file(&service_json, "http://127.0.0.1:47777", 47777, &stale, None);
    let host = OrchestratorHost::new(&state);

    let endpoint = host.endpoint("stopped").expect("stopped endpoint");
    assert_eq!(endpoint.session_id, session(SESSION));
    assert_eq!(endpoint.location, OrchestratorLocation::Node);
    assert_eq!(endpoint.state, OrchestratorNodeState::Stopped);
    assert!(endpoint.url.is_none(), "a stopped host has no url");
    assert!(endpoint.native_session_id.is_none());
    assert!(endpoint.auth.is_none(), "a stopped host has no auth");
    assert!(!serde_json::to_string(&endpoint).expect("stopped JSON").contains(&stale));

    let unknown = host.endpoint("ghost").expect_err("an unknown name is typed");
    assert_eq!(unknown.code, "not_found");
    assert!(!unknown.message.contains(&state.display().to_string()));
}

#[test]
fn agent_orchestrator_endpoint_without_a_session_names_the_orchestrator() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let name = "nosession";
    write_config(
        &state,
        &OrchestratorConfig {
            name: name.to_owned(),
            app: OrchestratorApp::Opencode,
            project: None,
            session: None,
            surface: None,
            command: None,
            args: Vec::new(),
            working_dir: None,
            service_json: None,
        },
    );
    let host = OrchestratorHost::new(&state);

    let error = host
        .endpoint(name)
        .expect_err("a config without a paired session is typed");
    assert_eq!(error.code, "config_invalid");
    let text = format!("{}: {}", error.code, error.message);
    assert!(text.contains(name), "the error names the orchestrator: {text}");
    assert!(
        text.contains("no paired session"),
        "the error names the failure class: {text}"
    );
    for forbidden in [state.display().to_string(), "config.json".to_owned()] {
        assert!(!text.contains(&forbidden), "the error leaked a forbidden value: {text}");
    }
}

#[test]
fn agent_orchestrator_endpoint_errors_never_echo_a_path_or_password() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "endpoint-broken", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command("endpoint-broken", OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");
    let service_json = OrchestratorHost::dir(&state, "endpoint-broken")
        .expect("dir")
        .join(".opencode/state/opencode/service.json");
    let marker = service_password();
    fs::write(
        &service_json,
        format!("{{\"url\":\"http://127.0.0.1:48888\",\"password\":\"{marker}\","),
    )
    .expect("corrupt service");
    fs::set_permissions(&service_json, fs::Permissions::from_mode(0o600)).expect("service mode");

    let error = host
        .endpoint("endpoint-broken")
        .expect_err("a corrupt service file is typed");
    assert_eq!(error.code, "config_invalid");
    let text = format!("{}: {}", error.code, error.message);
    assert!(
        text.contains("endpoint-broken"),
        "the error names the orchestrator: {text}"
    );
    for forbidden in [
        state.display().to_string(),
        service_json.display().to_string(),
        password,
        marker,
        "127.0.0.1".to_owned(),
        "48888".to_owned(),
    ] {
        assert!(!text.contains(&forbidden), "the error leaked a forbidden value: {text}");
    }

    // A service file wider than 0600 is refused for the same reason and just as quietly.
    write_service_file(
        &service_json,
        "http://127.0.0.1:48888",
        48888,
        &service_password(),
        None,
    );
    fs::set_permissions(&service_json, fs::Permissions::from_mode(0o644)).expect("wide service mode");
    let error = host
        .endpoint("endpoint-broken")
        .expect_err("a wide service file is typed");
    let text = format!("{}: {}", error.code, error.message);
    assert!(
        text.contains("endpoint-broken"),
        "the error names the orchestrator: {text}"
    );
    assert!(text.contains("0600"), "the error names the permission class: {text}");
    assert!(!text.contains(&service_json.display().to_string()), "{text}");

    let stopped = host.stop(&stop_command("endpoint-broken"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
}

/// Serves `GET /session` with a fixed body on a loopback port until dropped.
struct MockSessionServer {
    port: u16,
    seen_auth: Arc<Mutex<Vec<String>>>,
}

impl MockSessionServer {
    fn start(body: &'static str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().expect("addr").port();
        let seen_auth = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen_auth);
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                if let Some(line) = request
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                {
                    recorded.lock().unwrap().push(line.to_owned());
                }
                let response = if request.starts_with("GET /session ") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, seen_auth }
    }
}

fn start_live_with_mock(root: &Path, name: &str, mock_port: u16) -> (OrchestratorHost, PathBuf, PathBuf, String) {
    let state = agent_state(root);
    let working = project_root(root);
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root, name, &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command(name, OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");
    let config = host.config(name).expect("config").expect("materialized config");
    let service_json = PathBuf::from(config.service_json.expect("service path"));
    write_service_file(
        &service_json,
        &format!("http://127.0.0.1:{mock_port}"),
        mock_port,
        &password,
        None,
    );
    (host, state, service_json, password)
}

#[test]
fn agent_orchestrator_endpoint_discovers_and_persists_the_native_session_id() {
    let root = shim_tempdir();
    // The orchestrator is project-bound, so only sessions recorded in the checkout qualify.
    let checkout = root.path().join("project").display().to_string();
    let mock = MockSessionServer::start(Box::leak(format!(
        r#"[{{"id":"ses_old","directory":"{checkout}","time":{{"updated":1}}}},{{"id":"ses_other","directory":"/elsewhere","time":{{"updated":20}}}},{{"id":"ses_latest","directory":"{checkout}","time":{{"updated":9}}}}]"#
    ).into_boxed_str()));
    let (host, state, _service, password) = start_live_with_mock(root.path(), "discover-live", mock.port);
    let hint = OrchestratorHost::native_session_path(&state, "discover-live").expect("hint path");
    assert!(!hint.exists(), "a fresh start cleared the hint");

    let endpoint = host.endpoint("discover-live").expect("endpoint");
    assert_eq!(endpoint.native_session_id.as_deref(), Some("ses_latest"));
    assert_private_file(&hint);
    let text = fs::read_to_string(&hint).expect("hint text");
    assert!(text.contains("ses_latest"), "{text}");
    assert!(!text.contains(&password), "no secret in the hint: {text}");
    assert!(!text.contains("127.0.0.1"), "no URL in the hint: {text}");
    let auth = mock.seen_auth.lock().unwrap().clone();
    assert!(
        auth.iter().any(|line| line.contains("Basic ")),
        "discovery sends Basic auth: {auth:?}"
    );

    // The persisted hint now answers without the server.
    let again = host.endpoint("discover-live").expect("endpoint again");
    assert_eq!(again.native_session_id.as_deref(), Some("ses_latest"));

    let mut link = RecordingLink::default();
    let stopped = host.stop(&stop_command("discover-live"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    assert!(!hint.exists(), "stop clears the hint");
    let endpoint = host.endpoint("discover-live").expect("stopped endpoint");
    assert!(endpoint.native_session_id.is_none(), "a stopped host stays null");
}

#[test]
fn agent_orchestrator_endpoint_leaves_null_when_the_server_has_no_sessions() {
    let mock = MockSessionServer::start("[]");
    let root = shim_tempdir();
    let (host, state, _service, _password) = start_live_with_mock(root.path(), "discover-empty", mock.port);
    let endpoint = host.endpoint("discover-empty").expect("an empty list is not an error");
    assert!(endpoint.native_session_id.is_none());
    let hint = OrchestratorHost::native_session_path(&state, "discover-empty").expect("hint path");
    assert!(!hint.exists(), "nothing is persisted for an empty list");
}

// ---------------------------------------------------------------------------------------
// `agent orchestrator attach`: the node-local lease for a co-located desktop app.
// ---------------------------------------------------------------------------------------

use stackspirit_agent::{ATTACH_LEASE_FILE, AttachOptions};
use std::sync::atomic::{AtomicBool, Ordering};

/// Starts a live fake opencode host with a recorded native session and returns its parts.
fn live_attach_host(root: &Path, name: &str) -> (PathBuf, OrchestratorHost) {
    let state = agent_state(root);
    let working = project_root(root);
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root, name, &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command(name, OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");
    write_native_session_hint(&state, name, "ses_attach_native");
    (state, host)
}

fn lease_file(state: &Path, name: &str) -> PathBuf {
    OrchestratorHost::dir(state, name).expect("dir").join(ATTACH_LEASE_FILE)
}

fn attach_options(surface_id: &str, takeover: bool) -> AttachOptions {
    let mut options = AttachOptions::new(surface(surface_id), Some("StackSpirit · mac".to_owned()), takeover);
    options.drain = Duration::from_millis(50);
    options
}

#[test]
fn agent_attach_acquires_prints_no_token_heartbeats_and_releases() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-live");
    let mut hold = host
        .attach("attach-live", &attach_options(SURFACE_TWO, false))
        .expect("the first attach acquires");

    let grant = serde_json::to_string(hold.grant()).expect("grant JSON");
    assert!(!grant.contains("token"), "a node grant carries no token: {grant}");
    let value: serde_json::Value = serde_json::from_str(&grant).expect("grant value");
    assert_eq!(value["surface_id"], SURFACE_TWO);
    assert_eq!(value["endpoint"]["access"], "owner");
    assert_eq!(value["endpoint"]["location"], "node");
    assert_eq!(value["endpoint"]["url"], "http://127.0.0.1:54321");
    assert_eq!(value["endpoint"]["native_session_id"], "ses_attach_native");
    assert_eq!(value["owner"]["kind"], "desktop");
    // No agent socket in this fixture: the grant says it never reached the home (ss-267).
    assert_eq!(value["publish"], "no_agent");
    assert_eq!(value["owner"]["surface_id"], SURFACE_TWO);
    assert_eq!(value["owner"]["holder"], "stackspirit");

    let path = lease_file(&state, "attach-live");
    assert_private_file(&path);
    let before: serde_json::Value = serde_json::from_slice(&fs::read(&path).expect("lease")).expect("lease JSON");
    assert!(!before.to_string().contains("token"), "the lease record has no token");

    // The hold loop refreshes the heartbeat while it runs and ends on stop.
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| hold.hold(Duration::from_millis(200), &stop));
        wait_until(|| {
            let now: serde_json::Value = serde_json::from_slice(&fs::read(&path).expect("lease")).expect("lease JSON");
            now["heartbeat_at"] != before["heartbeat_at"]
        });
        stop.store(true, Ordering::SeqCst);
        handle.join().expect("hold thread").expect("a stop is a clean end");
    });

    hold.release();
    assert!(!path.exists(), "release removes the lease");
}

#[test]
fn agent_attach_refuses_a_live_lease_without_takeover_and_takeover_replaces_it() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-conflict");
    let mut first = host
        .attach("attach-conflict", &attach_options(SURFACE_TWO, false))
        .expect("first attach");

    let refused = host
        .attach("attach-conflict", &attach_options(SURFACE_THREE, false))
        .expect_err("a live lease refuses a plain attach");
    assert_eq!(refused.code, "lease_conflict", "{refused:?}");
    assert!(first.is_current(), "a refused attach leaves the holder alone");

    let second = host
        .attach("attach-conflict", &attach_options(SURFACE_THREE, true))
        .expect("takeover replaces the live lease");
    assert!(second.epoch() > first.epoch());
    assert_eq!(
        second.grant().owner.surface_id.as_ref().map(|id| id.0.as_str()),
        Some(SURFACE_THREE)
    );
    assert!(!first.is_current(), "the replaced holder notices");
    let lost = first.heartbeat().expect_err("a replaced holder cannot heartbeat");
    assert_eq!(lost.code, "lease_lost");
    let stop = AtomicBool::new(false);
    let lost = first
        .hold(Duration::from_millis(200), &stop)
        .expect_err("a replaced holder's hold ends with lease_lost");
    assert_eq!(lost.code, "lease_lost");

    // Releasing the replaced holder must not remove the new holder's lease.
    first.release();
    assert!(lease_file(&state, "attach-conflict").exists());
    second.release();
    assert!(!lease_file(&state, "attach-conflict").exists());
}

#[test]
fn agent_attach_replaces_a_stale_lease_without_takeover() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-stale");
    let stale = serde_json::json!({
        "surface": SURFACE_TWO,
        "kind": "chat",
        "holder": "stackspirit",
        "pid": std::process::id(),
        "epoch": 4,
        "acquired_at": "2020-01-01T00:00:00Z",
        "heartbeat_at": "2020-01-01T00:00:00Z",
    });
    let path = lease_file(&state, "attach-stale");
    fs::write(&path, serde_json::to_vec(&stale).expect("stale JSON")).expect("stale lease");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("stale mode");
    let hold = host
        .attach("attach-stale", &attach_options(SURFACE_THREE, false))
        .expect("a stale lease is replaceable");
    assert_eq!(hold.epoch(), 5);
}

#[test]
fn agent_attach_refuses_stopped_unpaired_and_mismatched_orchestrators() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-refuse");

    // Invalid surface ids never reach the lease.
    let bad = host
        .attach("attach-refuse", &AttachOptions::new(surface("short"), None, false))
        .expect_err("a surface id must be a ULID");
    assert_eq!(bad.code, "invalid_surface");

    // A revoked binding means the app has no owning surface.
    revoke_binding(&state, &surface(SURFACE));
    let unpaired = host
        .attach("attach-refuse", &attach_options(SURFACE_TWO, false))
        .expect_err("no paired surface");
    assert_eq!(unpaired.code, "not_owning_surface", "{unpaired:?}");
    write_binding(&state, &surface(SURFACE), &session(SESSION));

    // A pairing that moved to another session no longer matches the live serve.
    write_binding(&state, &surface(SURFACE_TWO), &session(SESSION_TWO));
    write_binding(&state, &surface(SURFACE), &session(SESSION_TWO));
    let mismatch = host
        .attach("attach-refuse", &attach_options(SURFACE_THREE, false))
        .expect_err("the live serve mirrors another session");
    assert_eq!(mismatch.code, "session_mismatch", "{mismatch:?}");
    write_binding(&state, &surface(SURFACE), &session(SESSION));

    // A stopped orchestrator has nothing to attach to.
    let mut link = RecordingLink::default();
    let stopped = host.stop(&stop_command("attach-refuse"), &mut link);
    assert!(stopped.accepted, "{stopped:?}");
    let stopped = host
        .attach("attach-refuse", &attach_options(SURFACE_THREE, false))
        .expect_err("a stopped orchestrator refuses");
    assert_eq!(stopped.code, "orchestrator_stopped", "{stopped:?}");
    assert!(
        !lease_file(&state, "attach-refuse").exists(),
        "a refusal leaves no lease"
    );

    let unknown = host
        .attach("ghost", &attach_options(SURFACE_THREE, false))
        .expect_err("an unknown name is typed");
    assert_eq!(unknown.code, "not_found");
}

// ---- orphaned app reaping (marker identity) ----

/// A fake app that sleeps and ignores the first SIGTERM (it exits on the second).
fn stubborn_script(root: &Path, label: &str) -> PathBuf {
    let script = root.join(format!("{label}-stubborn.sh"));
    let flag = root.join(format!("{label}-term-seen"));
    let body = format!(
        "#!/bin/sh\ntrap 'if [ -f \"{flag}\" ]; then exit 0; fi; : > \"{flag}\"' TERM\nparent=$PPID; i=0; while [ $i -lt 1200 ] && kill -0 $parent 2>/dev/null; do i=$((i+1)); sleep 0.05; done\n",
        flag = flag.display()
    );
    fs::write(&script, body).expect("stubborn script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("stubborn mode");
    script
}

/// Spawns a stand-in process in its own group; `marker` adds the orchestrator markers.
fn spawn_fake(script: &Path, marker: Option<(&str, &Path)>, extra_arg: Option<&str>) -> std::process::Child {
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(script);
    if let Some(arg) = extra_arg {
        command.arg(arg);
    }
    if let Some((name, home)) = marker {
        command
            .env("STACKSPIRIT_ORCHESTRATOR", name)
            .env("STACKSPIRIT_AGENT_HOME", home);
    }
    command.process_group(0);
    let child = command.spawn().expect("spawn fake app");
    // Wait until the shell has installed its trap, so the first TERM is really ignored.
    std::thread::sleep(Duration::from_millis(200));
    child
}

/// Live and not a zombie.
fn running(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit(')')
                    .next()
                    .map(|rest| rest.trim_start().starts_with(['S', 'R', 'D']))
            })
            .unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| {
                let stat = String::from_utf8_lossy(&out.stdout);
                let trimmed = stat.trim();
                !trimmed.is_empty() && !trimmed.starts_with('Z')
            })
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        false
    }
}

fn reap_host(state: &Path) -> OrchestratorHost {
    OrchestratorHost::new(state).with_stop_grace(Duration::from_millis(300))
}

#[test]
fn startup_reap_kills_a_marked_process_a_crashed_agent_left_behind() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let script = stubborn_script(root.path(), "crash");
    let mut orphan = spawn_fake(&script, Some(("crashed", &state)), None);
    let pid = orphan.id();
    assert!(running(pid));

    let host = reap_host(&state);
    let reaped = host.reap_orphans();
    assert_eq!(reaped.len(), 1, "{reaped:?}");
    assert_eq!(reaped[0].name, "crashed");
    assert_eq!(reaped[0].pid, pid);
    assert_eq!(reaped[0].reason.as_str(), "no_host_claim");
    assert!(!running(pid), "the orphan survived the startup reap");
    let _ = orphan.wait();
}

#[test]
fn duplicate_resume_kills_the_previous_process_group_before_spawning() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "dup", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();

    assert!(
        host.start(
            &start_command("dup", OrchestratorApp::Opencode),
            Some(&working),
            &mut link
        )
        .accepted
    );
    let first = last_pid(&count);
    let env = fs::read_to_string(format!("{}.env", count.display())).expect("env snapshot");
    assert_eq!(env_value(&env, "STACKSPIRIT_ORCHESTRATOR").as_deref(), Some("dup"));
    assert_eq!(
        env_value(&env, "STACKSPIRIT_AGENT_HOME").as_deref(),
        Some(state.display().to_string().as_str())
    );
    let host_json: serde_json::Value = serde_json::from_slice(
        &fs::read(OrchestratorHost::host_path(&state, "dup").expect("path")).expect("host.json"),
    )
    .expect("json");
    assert_eq!(host_json["pgid"], host_json["pid"], "the group id is recorded");

    // The claim is lost (agent restart, move, crash); the process is still running.
    fs::remove_file(OrchestratorHost::host_path(&state, "dup").expect("path")).expect("drop host.json");
    assert!(running(first));

    let resumed = host.start(&resume_command("dup"), None, &mut link);
    assert!(resumed.accepted, "{resumed:?}");
    let second = last_pid(&count);
    assert_ne!(first, second);
    wait_until(|| !running(first));
    assert!(running(second));

    host.stop(&stop_command("dup"), &mut link);
    wait_until(|| !running(second));
}

#[test]
fn reap_dry_run_kills_nothing_and_yes_kills_only_marked_processes() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let other_home = root.path().join("other-home");
    fs::create_dir_all(&other_home).expect("other home");
    let script = stubborn_script(root.path(), "reap");
    let mut marked = spawn_fake(&script, Some(("alpha", &state)), None);
    // A decoy with the same command line and no marker, one marked for another agent home,
    // and `--service` style processes with and without a marker.
    let mut decoy = spawn_fake(&script, None, None);
    let mut foreign = spawn_fake(&script, Some(("alpha", &other_home)), None);
    let mut service = spawn_fake(&script, None, Some("--service"));
    let mut marked_service = spawn_fake(&script, Some(("alpha", &state)), Some("--service"));

    let host = reap_host(&state);
    let orphans = host.scan_orphans();
    assert_eq!(orphans.len(), 1, "only the marked process is a candidate: {orphans:?}");
    assert_eq!(orphans[0].pid, marked.id());
    let json = serde_json::to_value(&orphans[0]).expect("json");
    let keys: Vec<&str> = json.as_object().expect("object").keys().map(String::as_str).collect();
    assert_eq!(keys.len(), 4, "safe fields only: {keys:?}");
    for key in ["name", "pid", "age_secs", "reason"] {
        assert!(keys.contains(&key), "{key} missing");
    }

    // A dry run is a scan: everything is still alive.
    for pid in [marked.id(), decoy.id(), foreign.id(), service.id(), marked_service.id()] {
        assert!(running(pid));
    }

    let gone = host.reap_orphans_now(&orphans);
    assert_eq!(gone.len(), 1);
    assert!(!running(marked.id()));
    for pid in [decoy.id(), foreign.id(), service.id(), marked_service.id()] {
        assert!(running(pid), "{pid} was not an orphan of this home and must survive");
    }

    for child in [&mut marked, &mut decoy, &mut foreign, &mut service, &mut marked_service] {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[test]
fn a_live_host_json_claim_is_not_an_orphan() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "claimed", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    assert!(
        host.start(
            &start_command("claimed", OrchestratorApp::Opencode),
            Some(&working),
            &mut link
        )
        .accepted
    );
    let pid = last_pid(&count);
    assert!(host.scan_orphans().is_empty(), "a claimed app must not be reaped");
    assert!(host.reap_orphans().is_empty());
    assert!(running(pid));

    // stop also sweeps a second marked process the claim never covered.
    let script = stubborn_script(root.path(), "extra");
    let mut extra = spawn_fake(&script, Some(("claimed", &state)), None);
    host.stop(&stop_command("claimed"), &mut link);
    assert!(!running(pid));
    assert!(!running(extra.id()), "stop must reap every process marked for the name");
    let _ = extra.wait();
}

// ---- agent restart keeps orchestrators ----

#[test]
fn agent_restart_adopts_a_live_marked_app_and_leaves_it_running() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "adopt", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    assert!(
        host.start(
            &start_command("adopt", OrchestratorApp::Opencode),
            Some(&working),
            &mut link
        )
        .accepted
    );
    let pid = last_pid(&count);

    // Shutdown leaves it running; a fresh host value is the restarted agent.
    host.release_all();
    assert!(running(pid), "shutdown must not kill the app");
    let restarted = host_with_app(&state, &script, &count, &password);
    let adopted = restarted.adopt_live();
    assert_eq!(adopted, vec!["adopt".to_owned()]);
    assert!(restarted.reap_orphans().is_empty());
    assert!(running(pid), "the app survives the restart");
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(OrchestratorHost::host_path(&state, "adopt").expect("path")).expect("host.json"),
    )
    .expect("json");
    assert_eq!(record["state"], "running");
    assert_eq!(record["pid"], pid);

    restarted.stop(&stop_command("adopt"), &mut link);
    wait_until(|| !running(pid));
}

struct IdleHandler;

impl stackspirit_agent::RunHandler for IdleHandler {
    fn accept(
        &self,
        _assignment: &stackspirit_protocol::AssignmentPayload,
    ) -> Result<stackspirit_agent::AcceptedRun, stackspirit_agent::HandlerReject> {
        Err(stackspirit_agent::HandlerReject::other("never assigned"))
    }

    fn run(&self, _accepted: stackspirit_agent::AcceptedRun, _sink: &mut dyn stackspirit_agent::RunSink) {}

    fn cancel(&self, _run: &stackspirit_protocol::RunId) {}

    fn cleanup(&self, _run: &stackspirit_protocol::RunId) {}
}

#[test]
fn agent_client_stop_exit_leaves_a_live_app_running() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "svcstop", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    assert!(
        host.start(
            &start_command("svcstop", OrchestratorApp::Opencode),
            Some(&working),
            &mut link
        )
        .accepted
    );
    let pid = last_pid(&count);

    // The agent runs to a stop (SIGTERM-style) exit with the app live.
    let key = NodeKey::generate(&state).expect("node key");
    let config = AgentConfig::new("home-1", node(), state.clone(), "example.invalid");
    config.write().expect("agent.json");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut client = AgentClient::new(
        state.clone(),
        key,
        config,
        Box::new(FakeHome::new(stop_command("unused"))),
        Arc::new(FixedClock(Timestamp::parse("2026-11-14T10:00:00Z").expect("timestamp"))),
    );
    client
        .run_as_service(&RunOptions::new(AgentRole::Surface), Arc::new(IdleHandler), stop)
        .expect("service run exits");

    assert!(running(pid), "an agent stop must not kill the app");
    assert!(
        OrchestratorHost::host_path(&state, "svcstop").expect("path").is_file(),
        "host.json must survive the agent exit"
    );

    host.stop(&stop_command("svcstop"), &mut link);
    wait_until(|| !running(pid));
}

#[test]
fn agent_restart_with_no_live_app_marks_stopped_and_kills_nothing() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), "gap", &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    assert!(
        host.start(
            &start_command("gap", OrchestratorApp::Opencode),
            Some(&working),
            &mut link
        )
        .accepted
    );
    let pid = last_pid(&count);
    // A bystander with a decoy command line must stay untouched.
    // (`sleep` rather than a fresh script: parallel tests forking can race a script's write.)
    let mut decoy = std::process::Command::new("sleep").arg("30").spawn().expect("decoy");

    // The app dies during the agent's absence.
    let _ = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .status();
    wait_until(|| !running(pid));

    let restarted = host_with_app(&state, &script, &count, &password);
    assert!(restarted.adopt_live().is_empty());
    assert!(restarted.reap_orphans().is_empty());
    let record: serde_json::Value = serde_json::from_slice(
        &fs::read(OrchestratorHost::host_path(&state, "gap").expect("path")).expect("host.json"),
    )
    .expect("json");
    assert_eq!(record["state"], "stopped");
    assert!(running(decoy.id()));
    let _ = decoy.kill();
    let _ = decoy.wait();
}

#[test]
fn agent_restart_reaps_a_marked_duplicate_without_a_claim_and_spares_a_decoy() {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let script = stubborn_script(root.path(), "dupe");
    let mut duplicate = spawn_fake(&script, Some(("ghost", &state)), None);
    let mut decoy = spawn_fake(&script, None, None);

    let host = reap_host(&state);
    assert!(host.adopt_live().is_empty());
    let reaped = host.reap_orphans();
    assert_eq!(reaped.len(), 1, "{reaped:?}");
    assert_eq!(reaped[0].pid, duplicate.id());
    assert!(!running(duplicate.id()));
    assert!(running(decoy.id()), "an unmarked look-alike must survive");
    let _ = duplicate.wait();
    let _ = decoy.kill();
    let _ = decoy.wait();
}

// ---------------------------------------------------------------------------------------
// The attach publishes its ownership to the home through the running agent's socket.
// ---------------------------------------------------------------------------------------

use stackspirit_agent::{SocketRequest, SocketResponse};
use stackspirit_protocol::OwnerStatus;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;

/// A stand-in for the running agent: it records each local request and answers it like the
/// home would (`conflict` refuses every publish).
struct FakeAgentSocket {
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeAgentSocket {
    fn start(state: &Path, conflict: bool) -> Self {
        let path = state.join("agent.sock");
        let listener = UnixListener::bind(&path).expect("bind fake agent socket");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
        listener.set_nonblocking(true).expect("nonblocking");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, halt) = (Arc::clone(&requests), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            while !halt.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                seen.lock().expect("requests").push(line.trim().to_owned());
                let request: SocketRequest = serde_json::from_str(&line).expect("socket request");
                let response = match request {
                    SocketRequest::OwnerPublish { .. } if conflict => SocketResponse::Owner {
                        status: OwnerStatus::Conflict,
                        epoch: 4,
                        holder: Some("OpenCode Desktop · macbook".to_owned()),
                        message: None,
                    },
                    SocketRequest::OwnerRelease { .. } => SocketResponse::Owner {
                        status: OwnerStatus::Released,
                        epoch: 8,
                        holder: Some("OpenCode Desktop · macbook".to_owned()),
                        message: None,
                    },
                    _ => SocketResponse::Owner {
                        status: OwnerStatus::Held,
                        epoch: 7,
                        holder: Some("StackSpirit Desktop · local".to_owned()),
                        message: None,
                    },
                };
                let mut stream = stream;
                let mut bytes = serde_json::to_vec(&response).expect("response");
                bytes.push(b'\n');
                let _ = stream.write_all(&bytes);
            }
        });
        Self {
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Drop for FakeAgentSocket {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn desktop_options(surface_id: &str, takeover: bool) -> AttachOptions {
    let mut options = AttachOptions::new(surface(surface_id), None, takeover);
    options.drain = Duration::from_millis(50);
    options
}

#[test]
fn agent_attach_publishes_a_desktop_owner_and_clears_it_on_release() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-publish");
    let agent = FakeAgentSocket::start(&state, false);

    let mut hold = host
        .attach("attach-publish", &desktop_options(SURFACE_TWO, true))
        .expect("attach publishes");
    assert!(hold.is_published());
    // The grant already shows what the home reports: desktop, labelled, with the home epoch.
    let value = serde_json::to_value(hold.grant()).expect("grant");
    assert_eq!(value["owner"]["kind"], "desktop");
    assert_eq!(value["owner"]["epoch"], 7);
    assert_eq!(value["owner"]["label"], "StackSpirit Desktop · local");
    assert_eq!(value["publish"], "published");

    hold.heartbeat().expect("heartbeat");
    hold.release();

    let requests = agent.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    let publish: serde_json::Value = serde_json::from_str(&requests[0]).expect("publish");
    assert_eq!(publish["kind"], "owner_publish");
    assert_eq!(publish["surface"], SURFACE_TWO);
    assert_eq!(publish["session"], SESSION);
    assert_eq!(publish["label"], "StackSpirit Desktop · local");
    assert_eq!(publish["takeover"], true);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&requests[1]).expect("beat")["kind"],
        "owner_heartbeat"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&requests[2]).expect("release")["kind"],
        "owner_release"
    );
    // No token, password or secret rides in any request.
    let password = service_password();
    for request in &requests {
        assert!(!request.contains("token"), "{request}");
        assert!(!request.contains(&password), "the app password stays local");
    }
    assert!(!lease_file(&state, "attach-publish").exists());
}

#[test]
fn agent_attach_refuses_when_the_home_has_a_live_owner_and_no_takeover() {
    let root = shim_tempdir();
    let (state, host) = live_attach_host(root.path(), "attach-home-conflict");
    let agent = FakeAgentSocket::start(&state, true);

    let refused = host
        .attach("attach-home-conflict", &desktop_options(SURFACE_TWO, false))
        .expect_err("a live home owner needs a confirmed takeover");
    assert_eq!(refused.code, "lease_conflict", "{refused:?}");
    assert!(refused.message.contains("OpenCode Desktop · macbook"), "{refused:?}");
    assert!(
        !lease_file(&state, "attach-home-conflict").exists(),
        "a refused attach writes no node-local lease"
    );
    assert_eq!(agent.requests().len(), 1);
}

// ---- ss-269: the endpoint reports the home owner and probes with the credential ----

fn basic_header(password: &str) -> String {
    // Standard padded base64 of `opencode:<password>`, built here so the test owns the oracle.
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = format!("opencode:{password}").into_bytes();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    format!("Basic {out}")
}

type SeenRequest = (String, Option<String>);

/// A loopback app API that answers 401 unless the exact Basic credential is sent.
struct AuthServer {
    port: u16,
    requests: Arc<Mutex<Vec<SeenRequest>>>,
}

impl AuthServer {
    fn start(expected: String) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind auth server");
        let port = listener.local_addr().expect("addr").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                let auth = request
                    .lines()
                    .find_map(|line| line.strip_prefix("Authorization: "))
                    .map(|value| value.trim().to_owned());
                let ok = auth.as_deref() == Some(expected.as_str());
                recorded.lock().unwrap().push((path, auth));
                let response = if ok {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]"
                } else {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { port, requests }
    }
}

/// A stand-in for the running agent: answers every `session_resume` tool call on `agent.sock`
/// with the home's MCP envelope carrying `owner`.
fn fake_home(state: &Path, owner: Option<serde_json::Value>, cached: bool) {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let path = state.join("agent.sock");
    let listener = UnixListener::bind(&path).expect("bind agent socket");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("socket mode");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut line = String::new();
            if BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut line)
                .is_err()
            {
                continue;
            }
            let request: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            assert_eq!(request["kind"], "tool_call");
            assert_eq!(request["tool"], "session_resume");
            assert!(
                request["arguments"].get("takeover").is_none(),
                "a read, never a takeover"
            );
            let text = serde_json::json!({"owner": owner, "is_owner": false}).to_string();
            let mut content = vec![serde_json::json!({"type": "text", "text": text})];
            if cached {
                content.push(serde_json::json!({"type": "text", "text": "as of now (cached read)"}));
            }
            let reply = serde_json::json!({
                "kind": "tool_result",
                "request_id": request["request_id"],
                "result": {"content": content, "isError": false},
            });
            let _ = writeln!(stream, "{reply}");
        }
    });
}

fn desktop_owner(surface_id: &str) -> serde_json::Value {
    serde_json::json!({
        "session_id": SESSION,
        "surface_id": surface_id,
        "kind": "desktop",
        "label": "StackSpirit Desktop · macbook",
        "holder": "stackspirit",
        "node": "macbook",
        "mode": "interactive",
        "state": "active",
        "activity": "idle",
        "epoch": 1,
        "acquired_at": "2026-12-01T10:00:00Z",
        "heartbeat_at": "2026-12-01T10:00:05Z",
    })
}

struct Live {
    _root: ShimDir,
    state: PathBuf,
    host: OrchestratorHost,
    link: RecordingLink,
    password: String,
}

/// Starts a fake app named `name`, then points its service file at `port`.
fn live_host(name: &str, port: u16) -> Live {
    let root = shim_tempdir();
    let state = agent_state(root.path());
    let working = project_root(root.path());
    write_binding(&state, &surface(SURFACE), &session(SESSION));
    let password = service_password();
    let (script, count) = fake_app(root.path(), name, &password);
    let host = host_with_app(&state, &script, &count, &password);
    let mut link = RecordingLink::default();
    let started = host.start(
        &start_command(name, OrchestratorApp::Opencode),
        Some(&working),
        &mut link,
    );
    assert!(started.accepted, "{started:?}");
    let config = host.config(name).expect("config").expect("materialized config");
    write_service_file(
        &PathBuf::from(config.service_json.expect("service path")),
        &format!("http://127.0.0.1:{port}"),
        port,
        &password,
        None,
    );
    Live {
        _root: root,
        state,
        host,
        link,
        password,
    }
}

#[test]
fn agent_endpoint_reports_the_home_desktop_owner_and_a_running_state() {
    let server = AuthServer::start(basic_header(&service_password()));
    let mut live = live_host("owner-live", server.port);
    fake_home(&live.state, Some(desktop_owner(SURFACE_TWO)), false);

    let endpoint = live.host.endpoint("owner-live").expect("endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Running);
    let owner = endpoint.owner.as_ref().expect("the home owner is reported");
    assert_eq!(owner.kind, stackspirit_protocol::SurfaceKind::Desktop);
    assert_eq!(owner.label.as_deref(), Some("StackSpirit Desktop · macbook"));
    assert_eq!(owner.holder, "stackspirit");
    assert_eq!(owner.epoch, 1);
    assert_eq!(
        endpoint.access,
        stackspirit_protocol::EndpointAccess::ReadOnly,
        "no node-local lease matches the owner"
    );
    let json = serde_json::to_string(&endpoint.owner).expect("owner json");
    assert!(!json.contains("token") && !json.contains(&live.password), "{json}");

    // A live node-local lease held by the owner's own surface makes the endpoint writable.
    let now = Timestamp::now();
    let lease = stackspirit_agent::AttachLeaseRecord {
        surface: surface(SURFACE_TWO),
        kind: stackspirit_protocol::SurfaceKind::Desktop,
        label: None,
        holder: "stackspirit".to_owned(),
        pid: std::process::id(),
        epoch: 1,
        acquired_at: now,
        heartbeat_at: now,
    };
    let dir = OrchestratorHost::dir(&live.state, "owner-live").expect("dir");
    fs::write(
        dir.join("attach-lease.json"),
        serde_json::to_vec(&lease).expect("lease"),
    )
    .expect("write lease");
    let endpoint = live.host.endpoint("owner-live").expect("endpoint");
    assert_eq!(endpoint.access, stackspirit_protocol::EndpointAccess::Owner);

    // A lease for some other surface does not.
    let other = stackspirit_agent::AttachLeaseRecord {
        surface: surface(SURFACE_THREE),
        ..lease
    };
    fs::write(
        dir.join("attach-lease.json"),
        serde_json::to_vec(&other).expect("lease"),
    )
    .expect("write lease");
    let endpoint = live.host.endpoint("owner-live").expect("endpoint");
    assert_eq!(endpoint.access, stackspirit_protocol::EndpointAccess::ReadOnly);

    live.host.stop(&stop_command("owner-live"), &mut live.link);
}

#[test]
fn agent_endpoint_without_a_home_owner_stays_null() {
    let server = AuthServer::start(basic_header(&service_password()));
    let mut live = live_host("owner-none", server.port);
    fake_home(&live.state, None, false);
    let endpoint = live.host.endpoint("owner-none").expect("endpoint");
    assert!(endpoint.owner.is_none(), "{endpoint:?}");
    assert_eq!(endpoint.access, stackspirit_protocol::EndpointAccess::ReadOnly);
    live.host.stop(&stop_command("owner-none"), &mut live.link);
}

#[test]
fn agent_endpoint_ignores_a_cached_owner_and_a_missing_agent() {
    let server = AuthServer::start(basic_header(&service_password()));
    let mut live = live_host("owner-cached", server.port);
    // No agent socket at all.
    assert!(live.host.endpoint("owner-cached").expect("endpoint").owner.is_none());
    // A cached read is not the home's current owner.
    fake_home(&live.state, Some(desktop_owner(SURFACE_TWO)), true);
    assert!(live.host.endpoint("owner-cached").expect("endpoint").owner.is_none());
    live.host.stop(&stop_command("owner-cached"), &mut live.link);
}

#[test]
fn agent_endpoint_probe_sends_the_service_credential_and_401_without_it_is_not_degraded() {
    let server = AuthServer::start(basic_header(&service_password()));
    let mut live = live_host("probe-auth", server.port);
    // A note from an earlier lost connection must not outlive a healthy, authenticated probe.
    live.host.mark_degraded().expect("degrade");
    let endpoint = live.host.endpoint("probe-auth").expect("endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Running, "{endpoint:?}");
    {
        let seen = server.requests.lock().unwrap();
        assert!(!seen.is_empty(), "the probe reached the app");
        let expected = basic_header(&live.password);
        assert!(
            seen.iter().all(|(_, auth)| auth.as_deref() == Some(expected.as_str())),
            "every probe carries the service credential, never an anonymous request: {seen:?}"
        );
    }
    live.host.stop(&stop_command("probe-auth"), &mut live.link);
}

#[test]
fn agent_endpoint_probe_degrades_only_when_the_credential_itself_is_refused() {
    let server = AuthServer::start(basic_header("some-other-password"));
    let mut live = live_host("probe-bad", server.port);
    let endpoint = live.host.endpoint("probe-bad").expect("endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Degraded, "{endpoint:?}");
    live.host.stop(&stop_command("probe-bad"), &mut live.link);
}

#[test]
fn agent_endpoint_stopped_has_no_owner_even_when_the_home_has_one() {
    let server = AuthServer::start(basic_header(&service_password()));
    let mut live = live_host("owner-stopped", server.port);
    fake_home(&live.state, Some(desktop_owner(SURFACE_TWO)), false);
    let stopped = live.host.stop(&stop_command("owner-stopped"), &mut live.link);
    assert!(stopped.accepted, "{stopped:?}");
    let endpoint = live.host.endpoint("owner-stopped").expect("endpoint");
    assert_eq!(endpoint.state, OrchestratorNodeState::Stopped);
    assert!(endpoint.owner.is_none(), "{endpoint:?}");
}
