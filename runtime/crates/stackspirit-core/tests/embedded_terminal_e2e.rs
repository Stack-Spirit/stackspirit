//! Embedded terminal end to end against a REAL tmux server.
//!
//! Hermetic: every test owns a private `TMUX_TMPDIR` and a unique `-L stackspirit-e2e-<n>` socket (the
//! guard kills the server on drop), a fake `claude`/`opencode` CLI that only records its argv, and
//! a fake command runner standing in for `opencode export`. No network, no real CLI, no user tmux.
//!
//! tmux panes take their `PATH` from the process that runs the tmux command, and a test cannot
//! change its own environment (`unsafe_code = forbid`). The tests that start the stock CLIs
//! therefore need the fake CLIs first on `PATH` and SKIP (loudly) otherwise.
//! `scripts/verify-embedded-terminal.sh` builds them (they answer `--e2e-fake`) and fixes `PATH`.
//! The fakes keep their state in the pane's working directory: `.<cli>.argv` records the
//! arguments and a `.hold` file keeps the pane open (otherwise the CLI exits at once).
//!
//! Covers: fixed slots `1..N` and in-place reuse without scrollback bleed, overflow `N+1`
//! windows that close on exit and on release, and `takeover` → `release` ingesting new transcript
//! turns idempotently into the session log.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use stackspirit_core::session::service::SessionService;
use stackspirit_core::surface::terminal_handoff::{release_terminal, resume_terminal, takeover_terminal};
use stackspirit_core::{AdapterRegistry, CommandOutput, CommandRunner, CommandSpec, CoreError, Deps, FixedRng};
use stackspirit_protocol::{
    CancelToken, EventType, Executor, FakeClock, MemoryLog, NewSession, NodeName, Project, SessionId, SessionRole,
    Timestamp,
};
use stackspirit_store::session_log::SessionLog;
use stackspirit_store::{NodePaths, SessionTerminal, Store, TerminalMode};
use stackspirit_tmux::{MANAGED_SESSION, Tmux};
use tempfile::{TempDir, tempdir};

static SOCKETS: AtomicU64 = AtomicU64::new(0);

/// `opencode export` stand-in: replays whatever JSON the test has set.
#[derive(Default)]
struct ExportRunner {
    json: Mutex<String>,
}

impl CommandRunner for ExportRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CoreError> {
        assert_eq!(spec.argv.first().map(String::as_str), Some("opencode"));
        assert_eq!(spec.argv.get(1).map(String::as_str), Some("export"));
        Ok(CommandOutput {
            exit_code: Some(0),
            output: self.json.lock().expect("export lock").clone().into_bytes(),
            ..CommandOutput::default()
        })
    }
}

struct Rig {
    _tmp: TempDir,
    tmux_dir: TempDir,
    socket: String,
    tmux: Tmux,
    deps: Deps,
    export: Arc<ExportRunner>,
    work: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.raw(&["kill-server"]);
    }
}

impl Rig {
    /// Returns `None` (a printed SKIP) when tmux is not installed.
    fn new(max_workers: u32) -> Option<Rig> {
        let tmp = tempdir().expect("tmp");
        let tmux_dir = tempdir().expect("tmux dir");
        let socket = format!(
            "stackspirit-e2e-{}-{}",
            std::process::id(),
            SOCKETS.fetch_add(1, Ordering::SeqCst)
        );
        let tmux = Tmux::in_private_dir(socket.clone(), tmux_dir.path()).expect("private tmux");
        if !tmux.has_tmux() {
            eprintln!("SKIP: tmux not installed");
            return None;
        }
        assert_ne!(tmux.socket_name(), Some("default"), "never the user's tmux server");
        assert_eq!(tmux.socket_dir(), Some(tmux_dir.path()));

        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).expect("work dir");
        std::fs::write(work.join(".hold"), "").expect("hold");

        let mut config = stackspirit_protocol::StackspiritConfig::with_defaults_for_tests();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).expect("project");
        config.project.path = Some(project.to_string_lossy().into_owned());
        config.node.max_workers = max_workers;
        let paths = NodePaths::new(tmp.path().join("node"));
        paths.ensure().expect("node paths");
        let export = Arc::new(ExportRunner::default());
        let deps = Deps {
            paths,
            config: Arc::new(config),
            node: NodeName::parse("local").expect("node"),
            clock: Arc::new(FakeClock::at(
                Timestamp::parse("2026-11-08T18:00:00Z").expect("timestamp"),
            )),
            log: Arc::new(MemoryLog::new()),
            adapters: Arc::new(AdapterRegistry::new()),
            windows: Arc::new(Tmux::in_private_dir(socket.clone(), tmux_dir.path()).expect("deps tmux")),
            git: Arc::new(stackspirit_core::deps::SystemGit::new(Arc::new(
                stackspirit_core::SystemRunner,
            ))),
            cmd: export.clone(),
            rng: Arc::new(FixedRng(0)),
        };
        let rig = Rig {
            _tmp: tmp,
            tmux_dir,
            socket,
            tmux,
            deps,
            export,
            work,
        };
        let now = Timestamp::parse("2026-11-08T18:00:00Z").expect("timestamp");
        rig.store()
            .upsert_project(&Project {
                name: rig.deps.config.project.name.clone(),
                path: project.to_string_lossy().into_owned(),
                remote_url: None,
                default_branch: "main".to_owned(),
                config: serde_json::json!({}),
                created_at: now,
                updated_at: now,
            })
            .expect("project row");
        rig.tmux.ensure_slots(max_workers).expect("ensure slots");
        Some(rig)
    }

    fn raw(&self, args: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .arg("-L")
            .arg(&self.socket)
            .args(args)
            .env("TMUX_TMPDIR", self.tmux_dir.path())
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .output()
            .expect("run tmux")
    }

    fn windows(&self) -> Vec<String> {
        let out = self.raw(&["list-windows", "-t", MANAGED_SESSION, "-F", "#{window_index}"]);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn store(&self) -> Store {
        Store::open(&self.deps.paths)
            .expect("store")
            .with_clock(self.deps.clock.clone())
    }

    fn argv_of(&self, cli: &str) -> String {
        let file = self.work.join(format!(".{cli}.argv"));
        assert!(
            poll(|| file.exists()),
            "{cli} never started; panes: {}",
            String::from_utf8_lossy(
                &self
                    .raw(&["capture-pane", "-p", "-t", &format!("{MANAGED_SESSION}:1")])
                    .stdout
            )
        );
        std::fs::read_to_string(file).expect("argv").trim().to_owned()
    }

    fn session(&self, executor: &str, native: Option<&str>) -> SessionId {
        let cwd = self.work.clone();
        let executor = Executor::parse(executor).expect("executor");
        let harness = executor.harness;
        let id = SessionService::new(self.deps.clone())
            .create_session(NewSession {
                project: Some(self.deps.config.project.name.clone()),
                job_id: None,
                role: SessionRole::Worker,
                title: "embedded terminal e2e".to_owned(),
                cwd,
                parent: None,
                executor: Some(executor),
            })
            .expect("create session");
        if let Some(native) = native {
            self.store()
                .upsert_native(&id, harness, native, &self.deps.node, 0)
                .expect("native");
        }
        id
    }

    /// Records the watch-mode `session_terminals` row dispatch writes for a worker in `slot`.
    fn watch_row(&self, session: &SessionId, slot: u32) {
        let window = self.tmux.ensure_slots(slot).expect("slots").pop().expect("slot window");
        self.store()
            .upsert_session_terminal(&SessionTerminal {
                session_id: session.clone(),
                run_id: None,
                node: "local".to_owned(),
                slot_index: Some(slot),
                tmux_socket: self.socket.clone(),
                tmux_tmpdir: self.tmux_dir.path().display().to_string(),
                tmux_session: MANAGED_SESSION.to_owned(),
                tmux_window_id: window.window_id,
                window_index: window.window_index,
                mode: TerminalMode::Watch,
                updated_at: stackspirit_protocol::Clock::now(&*self.deps.clock),
            })
            .expect("row");
    }

    fn set_export(&self, messages: &[(&str, &str, i64)]) {
        let list: Vec<_> = messages
            .iter()
            .map(|(id, text, created)| {
                serde_json::json!({"id": id, "type": "user", "content": text, "time": {"created": created}})
            })
            .collect();
        *self.export.json.lock().expect("lock") = serde_json::json!({"messages": list}).to_string();
    }

    fn user_events(&self, session: &SessionId) -> usize {
        SessionLog::open_read(&self.deps.paths, session)
            .expect("log")
            .read_all()
            .expect("read")
            .iter()
            .filter(|event| event.event_type == EventType::UserMessage)
            .count()
    }
}

/// Whether the fake stock CLIs are first on `PATH` (see the module docs).
fn fake_clis() -> bool {
    let ok = ["claude", "opencode"].iter().all(|cli| {
        Command::new(cli)
            .arg("--e2e-fake")
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("FAKE-E2E"))
    });
    if !ok {
        eprintln!("SKIP: fake claude/opencode not on PATH; run scripts/verify-embedded-terminal.sh");
    }
    ok
}

fn poll(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn screen(rig: &Rig, window_id: &str) -> String {
    rig.tmux.window_screen(window_id).unwrap_or_default()
}

#[test]
fn fixed_slots_are_reused_in_place_without_scrollback_bleed() {
    let Some(rig) = Rig::new(3) else { return };
    assert_eq!(rig.windows(), ["1", "2", "3"], "exactly slots 1..N");

    let slot = rig.tmux.ensure_slots(3).expect("slots")[0].clone();
    let noisy = argv(&[
        "sh",
        "-c",
        "i=0; while [ $i -lt 150 ]; do echo old-job-$i; i=$((i+1)); done",
    ]);
    // Through the same trait object dispatch and the handoff use.
    let first = rig
        .deps
        .windows
        .assign_slot(1, "1:job-a", &noisy, None)
        .expect("assign a");
    assert_eq!(first, slot, "same window id and index");
    assert!(poll(|| rig
        .tmux
        .managed_window_state(&slot.window_id)
        .ok()
        .flatten()
        .is_some_and(|s| s.pane_dead)));
    assert!(rig.tmux.window_history_size(&slot.window_id).expect("history") > 0);
    assert!(
        screen(&rig, &slot.window_id).contains("old-job-149"),
        "final screen stays visible"
    );

    let second = rig
        .deps
        .windows
        .assign_slot(1, "1:job-b", &argv(&["sh", "-c", "echo new-job; exec cat"]), None)
        .expect("assign b");
    assert_eq!(second, slot, "respawned in place, not recreated");
    assert!(poll(|| screen(&rig, &slot.window_id).contains("new-job")));
    assert_eq!(rig.tmux.window_history_size(&slot.window_id).expect("history"), 0);
    assert!(
        !screen(&rig, &slot.window_id).contains("old-job"),
        "no bleed from the prior job"
    );
    assert_eq!(rig.windows(), ["1", "2", "3"], "no overflow, no stale windows");
}

#[test]
fn overflow_window_opens_above_slots_when_all_are_busy_and_closes_on_exit_and_release() {
    if !fake_clis() {
        return;
    }
    let Some(rig) = Rig::new(1) else { return };
    // Slot 1 is held by another human session, so a resume must overflow to N+1.
    let holder = rig.session("opencode:deepseek/deepseek-flash", Some("oc-holder"));
    rig.watch_row(&holder, 1);
    takeover_terminal(&rig.deps, &rig.store(), &holder, &CancelToken::default()).expect("holder takeover");
    assert_eq!(rig.windows(), ["1"]);

    // Held overflow window: released explicitly.
    let kept = rig.session("opencode:deepseek/deepseek-flash", Some("oc-kept"));
    rig.set_export(&[]);
    let handoff = resume_terminal(&rig.deps, &rig.store(), &kept).expect("resume overflow");
    assert!(handoff.overflow && handoff.slot_index.is_none());
    assert_eq!(handoff.window_index, 2, "N+1");
    assert_eq!(rig.windows(), ["1", "2"]);
    let row = rig.store().session_terminal(&kept).expect("row").expect("row exists");
    assert_eq!((row.slot_index, row.mode), (None, TerminalMode::Interactive));
    let release = release_terminal(&rig.deps, &rig.store(), &kept).expect("release overflow");
    assert!(release.overflow_closed && release.slot_index.is_none());
    assert!(poll(|| rig.windows() == ["1"]), "overflow window closed on release");
    assert!(rig.store().session_terminal(&kept).expect("row").is_none());

    // Self-closing overflow window: the CLI exits (no hold file), the window disappears.
    std::fs::remove_file(rig.work.join(".hold")).expect("drop hold");
    let quick = rig.session("opencode:deepseek/deepseek-flash", Some("oc-quick"));
    let handoff = resume_terminal(&rig.deps, &rig.store(), &quick).expect("resume quick");
    assert!(handoff.overflow, "slot 1 is still held");
    assert!(
        poll(|| rig.windows() == ["1"]),
        "overflow closes automatically when the CLI exits"
    );
}

#[test]
fn takeover_resumes_the_native_session_and_release_ingests_idempotently() {
    if !fake_clis() {
        return;
    }
    let Some(rig) = Rig::new(2) else { return };
    let session = rig.session("claude-code:claude-sonnet-5-5@medium", Some("native-abc"));
    rig.watch_row(&session, 1);

    let handoff = takeover_terminal(&rig.deps, &rig.store(), &session, &CancelToken::default()).expect("takeover");
    assert_eq!(handoff.slot_index, Some(1));
    assert!(!handoff.overflow && !handoff.cancelled_turn);
    assert_eq!(handoff.program, "claude");
    assert_eq!(handoff.native_session_id.as_deref(), Some("native-abc"));
    assert_eq!(
        rig.argv_of("claude"),
        "--resume native-abc",
        "fake CLI resumed the native id"
    );
    let row = rig.store().session_terminal(&session).expect("row").expect("row");
    assert_eq!((row.slot_index, row.mode), (Some(1), TerminalMode::Interactive));
    assert_eq!(rig.windows(), ["1", "2"], "taken over in place, nothing new opened");
    assert!(
        rig.store().ownership(&session).expect("owner").is_some(),
        "terminal holds the lease"
    );

    // Transcript ingestion goes through the opencode path, whose export is injectable.
    let oc = rig.session("opencode:deepseek/deepseek-flash", Some("oc-1"));
    rig.watch_row(&oc, 2);
    let handoff = takeover_terminal(&rig.deps, &rig.store(), &oc, &CancelToken::default()).expect("oc takeover");
    assert_eq!(handoff.program, "opencode");
    assert_eq!(rig.argv_of("opencode"), "--session oc-1");

    rig.set_export(&[("m1", "first", 1_700_000_000_000), ("m2", "second", 1_700_000_001_000)]);
    let first = release_terminal(&rig.deps, &rig.store(), &oc).expect("release");
    assert_eq!(first.ingested, 2, "{first:?}");
    assert!(first.lease_released && first.slot_index == Some(2));
    assert_eq!(rig.user_events(&oc), 2);
    assert!(rig.store().session_terminal(&oc).expect("row").is_none());

    // Resume and release again with the same export plus one new turn: only the new one lands.
    let resumed = resume_terminal(&rig.deps, &rig.store(), &oc).expect("resume");
    assert!(!resumed.overflow, "slot 2 is idle again");
    rig.set_export(&[
        ("m1", "first", 1_700_000_000_000),
        ("m2", "second", 1_700_000_001_000),
        ("m3", "third", 1_700_000_002_000),
    ]);
    let second = release_terminal(&rig.deps, &rig.store(), &oc).expect("second release");
    assert_eq!(second.ingested, 1, "{second:?}");
    assert_eq!(second.duplicates, 2, "{second:?}");
    assert_eq!(rig.user_events(&oc), 3);

    // A third cycle with an unchanged transcript adds nothing.
    resume_terminal(&rig.deps, &rig.store(), &oc).expect("resume again");
    let third = release_terminal(&rig.deps, &rig.store(), &oc).expect("third release");
    assert_eq!((third.ingested, third.duplicates), (0, 3), "{third:?}");
    assert_eq!(rig.user_events(&oc), 3);
}
