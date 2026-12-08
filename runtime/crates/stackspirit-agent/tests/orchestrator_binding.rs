//! Project binding of the app-side session and the `doctor` report, against a fake loopback
//! opencode HTTP server. No real opencode, home directory or network is used.

use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use stackspirit_agent::orchestrator::orchestrator_instructions;
use stackspirit_agent::{AgentConfig, OrchestratorConfig, OrchestratorHost};
use stackspirit_protocol::{AgentPathMap, NodeName, OrchestratorApp, ProjectName};

const SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const SURFACE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";

/// A fake opencode: `GET` lists `sessions`, `POST` creates `ses_created` and records its body.
struct FakeOpencode {
    port: u16,
    posts: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl FakeOpencode {
    fn start(sessions: String) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let posts = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (posts_in, stop_in) = (Arc::clone(&posts), Arc::clone(&stop));
        thread::spawn(move || {
            while !stop_in.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).ok();
                stream.set_read_timeout(Some(Duration::from_millis(500))).ok();
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(read) = stream.read(&mut chunk) {
                    raw.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text
                            .lines()
                            .find_map(|line| line.strip_prefix("Content-Length: "))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if raw.len() >= split + 4 + length {
                            break;
                        }
                    }
                    if read == 0 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&raw).into_owned();
                let body = if text.starts_with("POST") {
                    posts_in
                        .lock()
                        .expect("posts")
                        .push(text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned());
                    r#"{"id":"ses_created"}"#.to_owned()
                } else {
                    sessions.clone()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self { port, posts, stop }
    }
}

impl Drop for FakeOpencode {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    state: PathBuf,
    checkout: PathBuf,
    host: OrchestratorHost,
}

fn private(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

fn fixture(name: &str, project: Option<&str>, port: Option<u16>) -> Fixture {
    let root = tempfile::tempdir().expect("temp");
    let state = root.path().join("agent");
    fs::create_dir_all(&state).expect("state");
    private(&state, 0o700);
    let checkout = root.path().join("code").join("cloud");
    fs::create_dir_all(&checkout).expect("checkout");
    fs::create_dir_all(state.join("worktrees")).expect("worktrees");
    let node = NodeName::parse("macbook").expect("node");
    let mut agent = AgentConfig::new("home-1", node, state.clone(), "example.invalid");
    if let Some(project) = project {
        agent = agent.with_path_maps(vec![AgentPathMap {
            project: ProjectName::parse(project).expect("project"),
            local_root: checkout.display().to_string(),
            worktree_root: Some(state.join("worktrees").display().to_string()),
            allow: vec!["src".to_owned()],
        }]);
    }
    agent.write().expect("agent config");
    let dir = OrchestratorHost::dir(&state, name).expect("dir");
    fs::create_dir_all(&dir).expect("orchestrator dir");
    private(&dir, 0o700);
    let service_json = dir.join(".opencode/state/opencode/service.json");
    if let Some(port) = port {
        fs::create_dir_all(service_json.parent().expect("parent")).expect("service dir");
        fs::write(
            &service_json,
            format!(
                r#"{{"port":{port},"url":"http://127.0.0.1:{port}","password":"{}","pid":1}}"#,
                "x".repeat(24)
            ),
        )
        .expect("service.json");
        private(&service_json, 0o600);
    }
    let config = OrchestratorConfig {
        name: name.to_owned(),
        app: OrchestratorApp::Opencode,
        project: project.map(|value| ProjectName::parse(value).expect("project")),
        session: None,
        surface: None,
        command: Some("opencode".to_owned()),
        args: vec!["serve".to_owned()],
        working_dir: Some(
            if project.is_some() {
                checkout.display()
            } else {
                dir.display()
            }
            .to_string(),
        ),
        service_json: Some(service_json.display().to_string()),
    };
    let path = OrchestratorHost::config_path(&state, name).expect("config path");
    fs::write(&path, serde_json::to_vec(&config).expect("json")).expect("config.json");
    private(&path, 0o600);
    let host = OrchestratorHost::new(state.clone());
    Fixture {
        _root: root,
        state,
        checkout,
        host,
    }
}

fn write_hint(fx: &Fixture, name: &str, id: &str) {
    let path = OrchestratorHost::native_session_path(&fx.state, name).expect("hint path");
    fs::write(&path, format!(r#"{{"native_session_id":"{id}"}}"#)).expect("hint");
    private(&path, 0o600);
}

fn read_hint(fx: &Fixture, name: &str) -> String {
    let path = OrchestratorHost::native_session_path(&fx.state, name).expect("hint path");
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).expect("hint")).expect("json");
    value["native_session_id"].as_str().expect("id").to_owned()
}

#[test]
fn a_session_recorded_elsewhere_is_rehomed_into_the_checkout() {
    let fake =
        FakeOpencode::start(r#"[{"id":"ses_old","directory":"/somewhere/else","time":{"updated":9}}]"#.to_owned());
    let fx = fixture("cloud", Some("cloud"), Some(fake.port));
    write_hint(&fx, "cloud", "ses_old");

    let rehome = fx.host.bind_native_session("cloud").expect("bind").expect("a re-home");
    assert_eq!(rehome.from.as_deref(), Some("ses_old"));
    assert_eq!(rehome.to, "ses_created");
    assert_eq!(read_hint(&fx, "cloud"), "ses_created");
    let posts = fake.posts.lock().expect("posts").clone();
    assert_eq!(posts.len(), 1, "exactly one session is created");
    assert!(
        posts[0].contains(&fx.checkout.display().to_string()),
        "the new session is created in the project checkout: {}",
        posts[0]
    );
    let note = rehome.note_text();
    assert!(
        note.contains("ses_old") && note.contains("ses_created") && note.contains("cloud"),
        "{note}"
    );
    assert!(
        !note.contains(&fx.checkout.display().to_string()),
        "the note never carries a path"
    );

    // The queued note is consumed exactly once.
    assert_eq!(fx.host.take_native_rehome("cloud"), Some(rehome));
    assert_eq!(fx.host.take_native_rehome("cloud"), None);
}

#[test]
fn a_session_already_in_the_checkout_is_kept_and_nothing_is_created() {
    let fx = fixture("cloud", Some("cloud"), None);
    let fake = FakeOpencode::start(format!(
        r#"[{{"id":"ses_ok","directory":"{}","time":{{"updated":9}}}}]"#,
        fx.checkout.display()
    ));
    let config = fx.host.config("cloud").expect("config").expect("some");
    let service_json = PathBuf::from(config.service_json.expect("service json"));
    fs::create_dir_all(service_json.parent().expect("parent")).expect("dir");
    fs::write(
        &service_json,
        format!(r#"{{"port":{},"password":"{}","pid":1}}"#, fake.port, "x".repeat(24)),
    )
    .expect("service");
    private(&service_json, 0o600);
    write_hint(&fx, "cloud", "ses_ok");

    assert_eq!(fx.host.bind_native_session("cloud").expect("bind"), None);
    assert!(fake.posts.lock().expect("posts").is_empty());
    assert_eq!(read_hint(&fx, "cloud"), "ses_ok");
    let report = fx.host.doctor("cloud").expect("doctor");
    assert_eq!(report.native_session_directory_matches_checkout, Some(true));
}

#[test]
fn project_less_orchestrator_is_never_rebound() {
    let fake = FakeOpencode::start("[]".to_owned());
    let fx = fixture("global", None, Some(fake.port));
    assert_eq!(fx.host.bind_native_session("global").expect("bind"), None);
    assert!(fake.posts.lock().expect("posts").is_empty());
}

#[test]
fn doctor_reports_safe_facts_for_global_and_cloud_without_secrets() {
    let global = fixture("global", None, None);
    let report = global.host.doctor("global").expect("doctor");
    assert_eq!(report.project, None);
    assert_eq!(report.checkout_present, None);
    assert_eq!(report.working_dir_matches_checkout, None);
    assert!(!report.native_session_id_present);
    assert!(!report.surface_bound);
    assert!(!report.mirror_enabled, "no surface, so nothing is mirrored");
    assert_eq!(report.mirror_lag_secs, None);
    assert!(!report.agent_socket_reachable);
    assert!(report.fixes().iter().any(|fix| fix.contains("surface")));

    let cloud = fixture("cloud", Some("cloud"), None);
    let report = cloud.host.doctor("cloud").expect("doctor");
    assert_eq!(report.project.as_deref(), Some("cloud"));
    assert_eq!(report.checkout_present, Some(true));
    assert_eq!(report.working_dir_matches_checkout, Some(true));
    let json = serde_json::to_string(&report).expect("json");
    for needle in ["password", "token", "agent.sock", &cloud.checkout.display().to_string()] {
        assert!(!json.contains(needle), "doctor output leaked {needle}: {json}");
    }
    for key in [
        "project",
        "checkout_present",
        "working_dir_matches_checkout",
        "native_session_id_present",
        "native_session_directory_matches_checkout",
        "mcp_command_resolves",
        "agent_socket_reachable",
        "surface_bound",
        "last_event_age_secs",
        "mirror_enabled",
        "mirror_lag_secs",
    ] {
        assert!(json.contains(&format!("\"{key}\"")), "missing {key}: {json}");
    }
    assert!(cloud.host.doctor("missing").is_err());
}

#[test]
fn doctor_flags_a_working_dir_that_is_not_the_mapped_checkout() {
    let fx = fixture("cloud", Some("cloud"), None);
    let mut config = fx.host.config("cloud").expect("config").expect("some");
    config.working_dir = Some(fx.state.display().to_string());
    let path = OrchestratorHost::config_path(&fx.state, "cloud").expect("path");
    fs::write(&path, serde_json::to_vec(&config).expect("json")).expect("write");
    private(&path, 0o600);
    let report = fx.host.doctor("cloud").expect("doctor");
    assert_eq!(report.working_dir_matches_checkout, Some(false));
    assert!(report.fixes().iter().any(|fix| fix.contains("working directory")));
    let _ = (SESSION, SURFACE);
}

#[test]
fn global_instructions_say_there_is_no_project_checkout() {
    let global = orchestrator_instructions(None);
    assert!(global.contains("no project checkout"), "{global}");
    assert!(global.contains("MCP tools"), "{global}");
    assert!(
        !global.contains("The project checkout is the working directory"),
        "{global}"
    );
    let project = orchestrator_instructions(Some(&ProjectName::parse("cloud").expect("project")));
    assert!(project.contains("The project checkout is the working directory"));
}
