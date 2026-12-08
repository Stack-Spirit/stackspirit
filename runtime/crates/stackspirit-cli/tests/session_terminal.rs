//! `stackspirit terminal info|attach` (compiled into the `session` test target) against a private tmux server (`-L stackspirit-<hash>` under the
//! test home's own `TMUX_TMPDIR`); `TestEnv` kills that server on drop.

use crate::common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use stackspirit_core::deps::{Deps, FixedRng, SystemGit, SystemRunner};
use stackspirit_core::session::service::SessionService;
use stackspirit_protocol::{NewSession, NodeName, SessionId, SessionRole};
use stackspirit_store::{NodePaths, SessionTerminal, TerminalMode};
use stackspirit_tmux::fake::FakeWindows;

fn new_session(env: &common::TestEnv) -> SessionId {
    let paths = NodePaths::new(env.home_path());
    let adapters = stackspirit_core::AdapterRegistry::from_config(&env.config).expect("adapters");
    let deps = Deps {
        paths,
        config: Arc::new(env.config.clone()),
        node: NodeName::parse("local").expect("node"),
        clock: Arc::new(stackspirit_protocol::SystemClock),
        log: Arc::new(stackspirit_protocol::NullLog),
        adapters: Arc::new(adapters),
        windows: Arc::new(FakeWindows::new()),
        git: Arc::new(SystemGit::new(Arc::new(SystemRunner))),
        cmd: Arc::new(SystemRunner),
        rng: Arc::new(FixedRng(0)),
    };
    SessionService::new(deps)
        .create_session(NewSession {
            project: Some(env.config.project.name.clone()),
            job_id: None,
            role: SessionRole::Worker,
            title: "terminal test".to_owned(),
            cwd: env.project_path().to_path_buf(),
            parent: None,
            executor: None,
        })
        .expect("create session")
}

fn record(env: &common::TestEnv, session: &SessionId, slot: u32, window_id: &str, mode: TerminalMode) {
    let tmux = env.tmux();
    env.store()
        .upsert_session_terminal(&SessionTerminal {
            session_id: session.clone(),
            run_id: None,
            node: "local".to_owned(),
            slot_index: Some(slot),
            tmux_socket: tmux.socket_name().expect("socket").to_owned(),
            tmux_tmpdir: tmux.socket_dir().expect("dir").display().to_string(),
            tmux_session: "stackspirit".to_owned(),
            tmux_window_id: window_id.to_owned(),
            window_index: slot,
            mode,
            updated_at: stackspirit_protocol::Clock::now(&stackspirit_protocol::SystemClock),
        })
        .expect("upsert terminal");
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn wait_for(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn terminal_info_json_reports_live_and_finished_windows() {
    let env = common::TestEnv::new();
    if !env.tmux().has_tmux() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let session = new_session(&env);
    let tmux = env.tmux();
    let slots = tmux.ensure_slots(2).expect("slots");
    tmux.assign_slot(2, "2:job-x", &argv(&["sh", "-c", "echo hi; exec cat"]), None)
        .expect("assign");
    record(&env, &session, 2, &slots[1].window_id, TerminalMode::Watch);

    let (code, info, stderr) = env.run_json(&["terminal", "info", session.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(info["session_id"], session.as_str());
    assert_eq!(info["node"], "local");
    assert_eq!(info["slot_index"], 2);
    assert_eq!(info["window_index"], 2);
    assert_eq!(info["mode"], "watch");
    assert_eq!(info["alive"], true);
    assert_eq!(info["can_takeover"], true);
    assert_eq!(info["can_resume"], false);
    assert_eq!(
        info["attach_hint"],
        format!("stackspirit terminal attach {} --readonly", session.as_str())
    );
    let text = info.to_string();
    assert!(!text.contains("tmux_tmpdir") && !text.contains(&env.tmux_dir().display().to_string()));
    assert_eq!(
        info.as_object().expect("object").len(),
        9,
        "exactly the documented fields"
    );

    // The process ends: the final screen remains attachable but the session is resumable.
    tmux.assign_slot(2, "2:job-y", &argv(&["true"]), None).expect("finish");
    assert!(wait_for(|| {
        let (_, info, _) = env.run_json(&["terminal", "info", session.as_str()]);
        info["alive"] == false
    }));
    let (_, info, _) = env.run_json(&["terminal", "info", session.as_str()]);
    assert_eq!(info["can_takeover"], false);
    assert_eq!(info["can_resume"], true);

    // Plain output works too.
    let (code, out, _) = env.run(&["terminal", "info", session.as_str()]);
    assert_eq!(code, 0);
    assert!(
        out.contains("slot:         2") && out.contains("mode:         watch"),
        "{out}"
    );
}

#[test]
fn terminal_info_for_unknown_session_fails() {
    let env = common::TestEnv::new();
    let session = new_session(&env);
    let (code, _, stderr) = env.run(&["terminal", "info", session.as_str()]);
    assert_ne!(code, 0);
    assert!(stderr.contains("no managed terminal"), "{stderr}");
}

#[test]
fn terminal_attach_builds_the_documented_command_and_checks_the_tag() {
    let env = common::TestEnv::new();
    if !env.tmux().has_tmux() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let session = new_session(&env);
    let tmux = env.tmux();
    let slots = tmux.ensure_slots(1).expect("slots");
    let id = slots[0].window_id.clone();
    record(&env, &session, 1, &id, TerminalMode::Watch);
    let socket = tmux.socket_name().expect("socket").to_owned();
    let tmpdir = tmux.socket_dir().expect("dir").display().to_string();

    // A watch terminal defaults to read-only.
    let (code, out, stderr) = env.run(&["terminal", "attach", session.as_str(), "--dry-run"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(out.contains(&format!("TMUX_TMPDIR={tmpdir}")), "{out}");
    assert!(
        out.contains(&format!(
            "tmux -L {socket} attach-session -r -t stackspirit ; select-window -t {id}"
        )),
        "{out}"
    );
    // `--interactive` overrides the default.
    let (_, out, _) = env.run(&["terminal", "attach", session.as_str(), "--interactive", "--dry-run"]);
    assert!(out.contains("attach-session -t stackspirit ; select-window"), "{out}");
    // The two flags conflict.
    let (code, _, _) = env.run(&[
        "terminal",
        "attach",
        session.as_str(),
        "--readonly",
        "--interactive",
        "--dry-run",
    ]);
    assert_ne!(code, 0);

    // An interactive terminal defaults to read-write.
    record(&env, &session, 1, &id, TerminalMode::Interactive);
    let (_, out, _) = env.run(&["terminal", "attach", session.as_str(), "--dry-run"]);
    assert!(!out.contains("attach-session -r"), "{out}");

    // An untagged window is refused.
    let raw = |args: &[&str]| {
        env.command("tmux")
            .arg("-L")
            .arg(&socket)
            .args(args)
            .output()
            .expect("raw tmux")
    };
    raw(&["set-option", "-w", "-t", &id, "-u", "@stackspirit"]);
    let (code, _, stderr) = env.run(&["terminal", "attach", session.as_str(), "--dry-run"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("@stackspirit=1"), "{stderr}");
}

#[test]
fn terminal_resume_uses_an_idle_slot_then_overflow_and_release_frees_both() {
    let env = common::TestEnv::new();
    if !env.tmux().has_tmux() {
        eprintln!("SKIP: tmux not installed");
        return;
    }
    let slots = env.config.node.max_workers;
    let mut sessions = Vec::new();
    for _ in 0..=slots {
        sessions.push(new_session(&env));
    }
    // Every fixed slot gets a human session, the next one overflows.
    for (index, session) in sessions.iter().enumerate() {
        let (code, out, stderr) = env.run_json(&["terminal", "resume", session.as_str()]);
        assert_eq!(code, 0, "{stderr}");
        if index < slots as usize {
            assert_eq!(out["overflow"], false, "{out}");
            assert!(out["slot_index"].is_number(), "{out}");
        } else {
            assert_eq!(out["overflow"], true, "{out}");
            assert!(out["slot_index"].is_null(), "{out}");
            assert!(out["window_index"].as_u64().expect("index") > u64::from(slots), "{out}");
        }
        assert_eq!(out["mode"], "interactive");
    }
    let overflow = sessions.last().expect("sessions");
    let row = env.store().session_terminal(overflow).expect("row").expect("present");
    assert_eq!(row.slot_index, None);
    assert_eq!(row.mode, TerminalMode::Interactive);

    let (code, out, stderr) = env.run_json(&["terminal", "release", overflow.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(out["overflow_closed"], true, "{out}");
    assert!(env.store().session_terminal(overflow).expect("row").is_none());

    let first = &sessions[0];
    let (code, out, stderr) = env.run_json(&["terminal", "release", first.as_str()]);
    assert_eq!(code, 0, "{stderr}");
    assert!(out["slot_index"].is_number(), "{out}");
    assert!(env.store().session_terminal(first).expect("row").is_none());
}

#[test]
fn terminal_takeover_without_a_terminal_is_refused() {
    let env = common::TestEnv::new();
    let session = new_session(&env);
    let (code, _, stderr) = env.run(&["terminal", "takeover", session.as_str()]);
    assert_ne!(code, 0);
    assert!(stderr.contains("no managed terminal"), "{stderr}");
}
