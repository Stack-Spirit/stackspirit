//! Marker-based adopt/reap/duplicate logic driven by an injected fake process table, so it
//! runs on every platform; a real-reader test spawns a child with the markers set.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stackspirit_agent::OrchestratorHost;
use stackspirit_agent::orchestrator::{ProcEntry, ProcMarkers, ProcessProbe};

/// A fake process table: the listed entries, plus optional listening ports per pid.
#[derive(Default)]
struct FakeProbe {
    entries: Mutex<Vec<ProcEntry>>,
    ports: Mutex<Vec<(u32, u16)>>,
}

impl ProcessProbe for FakeProbe {
    fn list(&self) -> Vec<ProcEntry> {
        self.entries.lock().expect("entries").clone()
    }
    fn listening_ports(&self, pid: u32) -> Vec<u16> {
        self.ports
            .lock()
            .expect("ports")
            .iter()
            .filter(|(p, _)| *p == pid)
            .map(|(_, port)| *port)
            .collect()
    }
}

fn entry(child: &Child, markers: Option<(&str, &Path)>, service: bool) -> ProcEntry {
    let pid = child.id();
    ProcEntry {
        pid,
        ppid: 1,
        pgid: pid,
        dead: false,
        age_secs: 5,
        service,
        markers: Some(match markers {
            Some((name, home)) => ProcMarkers {
                orchestrator: Some(name.to_owned()),
                agent_home: Some(home.display().to_string()),
            },
            None => ProcMarkers::default(),
        }),
    }
}

/// A real sleeping process in its own group (so group signals work).
fn spawn_sleeper() -> Child {
    Command::new("sleep")
        .arg("300")
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep")
}

fn alive(child: &mut Child) -> bool {
    child.try_wait().expect("try_wait").is_none()
}

fn state_dir(root: &Path) -> std::path::PathBuf {
    let state = root.join("agent");
    fs::create_dir_all(&state).expect("state dir");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).expect("mode");
    state
}

fn write_host(state: &Path, name: &str, pid: u32) {
    let dir = state.join("orchestrators").join(name);
    fs::create_dir_all(&dir).expect("orch dir");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("mode");
    let body = serde_json::json!({
        "name": name, "app": "opencode", "pid": pid, "pgid": pid,
        "state": "running", "started_at": "2026-11-30T00:00:00Z"
    });
    let path = dir.join("host.json");
    fs::write(&path, serde_json::to_vec(&body).expect("json")).expect("host.json");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
}

fn host(state: &Path, probe: Arc<FakeProbe>) -> OrchestratorHost {
    OrchestratorHost::new(state)
        .with_stop_grace(Duration::from_millis(300))
        .with_process_probe(probe)
}

fn reap_and_wait(children: &mut [&mut Child]) {
    for child in children {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[test]
fn adopt_live_keeps_a_marked_app_found_through_the_injected_reader() {
    let root = tempfile::tempdir().expect("temp dir");
    let state = state_dir(root.path());
    let mut app = spawn_sleeper();
    write_host(&state, "global", app.id());
    let probe = Arc::new(FakeProbe::default());
    probe
        .entries
        .lock()
        .expect("e")
        .push(entry(&app, Some(("global", &state)), false));

    let host = host(&state, probe);
    assert_eq!(host.adopt_live(), vec!["global".to_owned()]);
    assert!(alive(&mut app));
    reap_and_wait(&mut [&mut app]);
}

#[test]
fn adopt_live_marks_stopped_when_the_reader_finds_no_marker() {
    let root = tempfile::tempdir().expect("temp dir");
    let state = state_dir(root.path());
    let mut app = spawn_sleeper();
    write_host(&state, "global", app.id());
    let probe = Arc::new(FakeProbe::default());
    // Alive, but no markers: an unrelated process must not be adopted.
    probe.entries.lock().expect("e").push(entry(&app, None, false));

    let host = host(&state, probe);
    assert!(host.adopt_live().is_empty());
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("orchestrators/global/host.json")).expect("read")).expect("json");
    assert_eq!(record["state"], "stopped");
    assert!(alive(&mut app), "adopt never kills");
    reap_and_wait(&mut [&mut app]);
}

#[test]
fn reap_acts_on_markers_from_the_reader_and_spares_decoys_and_the_service_engine() {
    let root = tempfile::tempdir().expect("temp dir");
    let state = state_dir(root.path());
    let mut orphan = spawn_sleeper();
    let mut decoy = spawn_sleeper();
    let mut service = spawn_sleeper();
    let mut other_home = spawn_sleeper();
    let probe = Arc::new(FakeProbe::default());
    {
        let mut entries = probe.entries.lock().expect("e");
        entries.push(entry(&orphan, Some(("ghost", &state)), false));
        entries.push(entry(&decoy, None, false));
        entries.push(entry(&service, Some(("global", &state)), true));
        entries.push(entry(&other_home, Some(("ghost", Path::new("/somewhere/else"))), false));
    }
    let host = host(&state, probe);
    let orphans = host.scan_orphans();
    assert_eq!(orphans.len(), 1, "{orphans:?}");
    assert_eq!(orphans[0].pid, orphan.id());
    let reaped = host.reap_orphans_now(&orphans);
    assert_eq!(reaped.len(), 1);
    assert!(orphan.wait().is_ok());
    assert!(alive(&mut decoy), "an unmarked look-alike must survive");
    assert!(alive(&mut service), "the --service engine must survive");
    assert!(alive(&mut other_home), "another home's app must survive");
    reap_and_wait(&mut [&mut decoy, &mut service, &mut other_home]);
}

#[test]
fn duplicates_keep_the_host_json_pid_and_remove_the_other_group_with_one_note() {
    let root = tempfile::tempdir().expect("temp dir");
    let state = state_dir(root.path());
    let mut keep = spawn_sleeper();
    let mut extra = spawn_sleeper();
    write_host(&state, "global", keep.id());
    let probe = Arc::new(FakeProbe::default());
    {
        let mut entries = probe.entries.lock().expect("e");
        // The duplicate has the lower pid order irrelevant: host.json decides.
        entries.push(entry(&extra, Some(("global", &state)), false));
        entries.push(entry(&keep, Some(("global", &state)), false));
    }
    let host = host(&state, probe);
    assert_eq!(host.adopt_live(), vec!["global".to_owned()]);
    assert!(extra.wait().is_ok(), "the duplicate group must be terminated");
    assert!(alive(&mut keep), "the host.json process must be kept");
    let notes = host.take_pending_notes("global");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(&format!("kept pid {}", keep.id())), "{notes:?}");
    assert!(notes[0].contains(&format!("removed pid {}", extra.id())), "{notes:?}");
    assert!(host.take_pending_notes("global").is_empty());
    reap_and_wait(&mut [&mut keep]);
}

#[test]
fn duplicates_fall_back_to_the_service_json_port_when_the_recorded_pid_is_dead() {
    let root = tempfile::tempdir().expect("temp dir");
    let state = state_dir(root.path());
    let mut keep = spawn_sleeper();
    let mut extra = spawn_sleeper();
    // host.json names a pid that no longer exists.
    let mut gone = spawn_sleeper();
    let gone_pid = gone.id();
    let _ = gone.kill();
    let _ = gone.wait();
    write_host(&state, "global", gone_pid);
    let service_json = root.path().join("service.json");
    fs::write(
        &service_json,
        r#"{"url":"http://127.0.0.1:4096","port":4096,"password":"x"}"#,
    )
    .expect("service");
    fs::set_permissions(&service_json, fs::Permissions::from_mode(0o600)).expect("mode");
    let config = serde_json::json!({
        "name": "global", "app": "opencode", "service_json": service_json.display().to_string()
    });
    let config_path = state.join("orchestrators/global/config.json");
    fs::write(&config_path, serde_json::to_vec(&config).expect("json")).expect("config");
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o600)).expect("mode");

    let probe = Arc::new(FakeProbe::default());
    {
        let mut entries = probe.entries.lock().expect("e");
        entries.push(entry(&extra, Some(("global", &state)), false));
        entries.push(entry(&keep, Some(("global", &state)), false));
        probe
            .ports
            .lock()
            .expect("p")
            .extend([(keep.id(), 4096), (extra.id(), 4098)]);
    }
    let host = host(&state, probe);
    assert_eq!(host.adopt_live(), vec!["global".to_owned()]);
    assert!(extra.wait().is_ok());
    assert!(alive(&mut keep));
    reap_and_wait(&mut [&mut keep]);
}

#[test]
fn process_markers_reads_only_the_two_variables_of_a_real_child() {
    let mut child = Command::new("sleep")
        .arg("300")
        .env("STACKSPIRIT_ORCHESTRATOR", "probe")
        .env("STACKSPIRIT_AGENT_HOME", "/tmp/with space/home")
        .env("STACKSPIRIT_UNRELATED", "nope")
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn");
    std::thread::sleep(Duration::from_millis(200));
    let markers = stackspirit_agent::orchestrator::process_markers(child.id());
    let _ = child.kill();
    let _ = child.wait();
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        let markers = markers.expect("this platform can read a child's environment");
        assert_eq!(markers.orchestrator.as_deref(), Some("probe"));
        assert_eq!(markers.agent_home.as_deref(), Some("/tmp/with space/home"));
    } else {
        assert!(markers.is_none());
    }
}
