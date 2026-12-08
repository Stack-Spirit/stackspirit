//! The shared Brain: hot tier, fail-open recall, PreCompact and JobCompleted retention with
//! secret redaction, and the Brain Snapshot in `session_context`.

mod support;

use std::sync::{Arc, Mutex};

use stackspirit_core::brain::hot::{HOT_MAX_BYTES, HotFile, HotUpdate, read_hot, update_hot};
use stackspirit_core::brain::{Brain, BrainScope, RetainKind, job_completed, local, pre_compact_hook};
use stackspirit_core::session::bridge::{AppendKind, AppendRequest, session_append, session_context};
use stackspirit_core::session::compaction::compact_session_rolling;
use stackspirit_core::session::service::SessionService;
use stackspirit_core::{AdapterRegistry, CommandOutput, CommandRunner, CommandSpec, CoreError, Deps, FixedRng};
use stackspirit_protocol::{
    JobId, JobKind, NewJob, NewSession, NodeName, ProjectName, Role, SessionId, SessionRole, StackspiritConfig,
    Timestamp,
};
use stackspirit_store::NodePaths;
use support::fake_git::FakeGit;
use tempfile::TempDir;

/// Records every command; answers as an installed (or absent) `hindsight-embed`.
struct FakeHindsight {
    installed: bool,
    calls: Mutex<Vec<Vec<String>>>,
}

impl CommandRunner for FakeHindsight {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CoreError> {
        self.calls.lock().unwrap().push(spec.argv.clone());
        if !self.installed {
            return Ok(CommandOutput {
                exit_code: Some(127),
                output: b"not found".to_vec(),
                ..CommandOutput::default()
            });
        }
        let out = match spec.argv.get(2).map(String::as_str) {
            Some("recall") => "remembered: the deploy uses blue green".to_owned(),
            Some("reflect") => "Standing model: deploys are blue green.".to_owned(),
            _ => "hindsight-embed 0.4.0".to_owned(),
        };
        Ok(CommandOutput {
            exit_code: Some(0),
            output: out.into_bytes(),
            ..CommandOutput::default()
        })
    }
}

fn deps(tmp: &TempDir, runner: Arc<FakeHindsight>) -> Deps {
    let paths = NodePaths::new(tmp.path().join("node"));
    paths.ensure().expect("node paths");
    let mut config = StackspiritConfig::with_defaults_for_tests();
    let project = tmp.path().join("project");
    std::fs::create_dir_all(&project).expect("project dir");
    config.project.path = Some(project.to_string_lossy().into_owned());
    Deps {
        paths,
        config: Arc::new(config),
        node: NodeName::parse("home-1").expect("node"),
        clock: Arc::new(stackspirit_protocol::FakeClock::at(
            Timestamp::parse("2026-11-18T18:00:00Z").expect("ts"),
        )),
        log: Arc::new(stackspirit_protocol::MemoryLog::new()),
        adapters: Arc::new(AdapterRegistry::new()),
        windows: Arc::new(stackspirit_tmux::fake::FakeWindows::new()),
        git: Arc::new(FakeGit::new()),
        cmd: runner,
        rng: Arc::new(FixedRng(0)),
    }
}

fn runner(installed: bool) -> Arc<FakeHindsight> {
    Arc::new(FakeHindsight {
        installed,
        calls: Mutex::new(Vec::new()),
    })
}

fn secret() -> String {
    format!("{}-{}-{}", "sk", "ant-api03", "FAKE00000000000000000000000000000000")
}

fn new_session(deps: &Deps) -> SessionId {
    SessionService::new(deps.clone())
        .create_session(NewSession {
            project: None,
            job_id: None,
            role: SessionRole::User,
            title: "Brain test".to_owned(),
            cwd: deps.paths.root().join("..").join("project"),
            parent: None,
            executor: None,
        })
        .expect("session")
}

fn append(deps: &Deps, session: &SessionId, text: &str, key: &str) {
    let store = deps.open_store().expect("store");
    session_append(
        deps,
        &store,
        &AppendRequest {
            session: session.clone(),
            kind: AppendKind::User,
            text: text.to_owned(),
            idempotency_key: key.to_owned(),
            actor: "session:test/surface:test".to_owned(),
            origin: "test".to_owned(),
        },
    )
    .expect("append");
}

#[test]
fn hot_tier_appends_replaces_dedupes_and_caps() {
    let tmp = TempDir::new().unwrap();
    let deps = deps(&tmp, runner(false));
    let scope = BrainScope::global();
    update_hot(
        &deps,
        &scope,
        HotFile::Memory,
        &HotUpdate::Append("API runs on port 8080".into()),
    )
    .unwrap();
    update_hot(
        &deps,
        &scope,
        HotFile::Memory,
        &HotUpdate::Append("API runs on port 8080".into()),
    )
    .unwrap();
    let hot = read_hot(&deps, &scope).unwrap();
    assert_eq!(hot.memory.matches("port 8080").count(), 1, "{}", hot.memory);
    assert!(hot.memory.starts_with("# MEMORY (global)"));

    update_hot(
        &deps,
        &scope,
        HotFile::Decisions,
        &HotUpdate::Replace("- use sqlite".into()),
    )
    .unwrap();
    assert!(read_hot(&deps, &scope).unwrap().decisions.contains("use sqlite"));

    for index in 0..400 {
        update_hot(
            &deps,
            &scope,
            HotFile::Memory,
            &HotUpdate::Append(format!("fact number {index} padding padding")),
        )
        .unwrap();
    }
    let memory = read_hot(&deps, &scope).unwrap().memory;
    assert!(memory.len() <= HOT_MAX_BYTES + 1, "{}", memory.len());
    assert!(memory.contains("fact number 399"), "newest bullet survives");
    assert!(memory.starts_with('#'), "heading survives");
}

#[test]
fn scope_rejects_path_tricks() {
    for bad in ["", "../x", "a/b", ".hidden"] {
        assert!(BrainScope::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(BrainScope::parse("my-proj").unwrap().bank(), "stackspirit-my-proj");
}

#[test]
fn recall_fails_open_to_the_local_index_without_hindsight() {
    let tmp = TempDir::new().unwrap();
    let deps = deps(&tmp, runner(false));
    let brain = Brain::new(&deps, BrainScope::global());
    let outcome = brain
        .retain("We deploy with blue green releases", RetainKind::Decision, "test")
        .unwrap();
    assert!(!outcome.hindsight);
    assert!(outcome.fallback_reason.is_some());
    // The decision also reached the hot tier.
    assert!(
        read_hot(&deps, &BrainScope::global())
            .unwrap()
            .decisions
            .contains("blue green")
    );

    let result = brain.recall("blue green deploy", None).unwrap();
    assert!(!result.hindsight);
    assert!(result.hits.iter().all(|hit| hit.source == "local"));
    assert!(
        result.hits.iter().any(|hit| hit.text.contains("blue green")),
        "{result:?}"
    );
    assert!(brain.recall("zzzunrelated", None).unwrap().hits.is_empty());
    assert_eq!(brain.status().unwrap()["mode"], "fail_open_local");
}

#[test]
fn recall_and_retain_use_hindsight_when_installed_and_redact() {
    let tmp = TempDir::new().unwrap();
    let fake = runner(true);
    let deps = deps(&tmp, fake.clone());
    let brain = Brain::new(&deps, BrainScope::global());
    let secret = secret();
    let outcome = brain
        .retain(&format!("token is {secret}"), RetainKind::Note, "test")
        .unwrap();
    assert!(outcome.hindsight);
    let calls = fake.calls.lock().unwrap().clone();
    assert!(calls.iter().all(|argv| !argv.join(" ").contains(&secret)), "{calls:?}");
    let logged = std::fs::read_to_string(local::log_path(&deps, &BrainScope::global())).unwrap();
    assert!(!logged.contains(&secret));

    let result = brain.recall("deploy", Some(3)).unwrap();
    assert!(result.hindsight);
    assert_eq!(result.hits[0].source, "hindsight");

    brain.reflect().unwrap();
    assert!(brain.snapshot().unwrap().mental_model.unwrap().contains("blue green"));
}

#[test]
fn pre_compact_retains_redacted_turns_even_without_hindsight() {
    let tmp = TempDir::new().unwrap();
    let deps = deps(&tmp, runner(false));
    let session = new_session(&deps);
    let secret = secret();
    append(&deps, &session, &format!("my key is {secret}"), "k0");
    for index in 1..6 {
        append(&deps, &session, &format!("turn number {index}"), &format!("k{index}"));
    }
    let store = deps.open_store().unwrap();
    let hook = pre_compact_hook(&deps, None);
    let outcome = compact_session_rolling(&deps, &store, &session, 2, Some(&hook)).unwrap();
    assert_eq!(outcome.folded_turns, 4);
    let entries = local::read_all(&deps, &BrainScope::global()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, "compaction");
    assert!(entries[0].text.contains("turn number 1"));
    assert!(!entries[0].text.contains(&secret), "{}", entries[0].text);
}

#[test]
fn job_completed_ingests_a_redacted_report_summary() {
    let tmp = TempDir::new().unwrap();
    let fake = runner(true);
    let deps = deps(&tmp, fake.clone());
    let store = deps.open_store().unwrap();
    let project = ProjectName::parse("_node").unwrap();
    let new = NewJob {
        id: JobId::parse("job-1").unwrap(),
        title: "Add widget".to_owned(),
        kind: JobKind::Build,
        role: Role::Worker,
        profile: Some("worker".to_owned()),
        needs: Vec::new(),
        owns: vec!["src/**".to_owned()],
        reads: Vec::new(),
        gates: None,
        priority: None,
        loop_: None,
        brief_text: None,
    };
    let job = store.insert_job(&project, &new, "test").expect("job");
    let root = tmp.path().join("wt");
    let report = root.join(&job.report);
    std::fs::create_dir_all(report.parent().unwrap()).unwrap();
    std::fs::write(
        &report,
        format!(
            "---\njob: job-1\nstatus: done\nowner: x\n---\nAdded the widget. key {}\n",
            secret()
        ),
    )
    .unwrap();

    let handle = job_completed(&deps, &job, &[root.as_path()]).expect("reflect thread because hindsight accepted");
    handle.join().unwrap();
    for scope in ["_node", "global"] {
        let entries = local::read_all(&deps, &BrainScope::parse(scope).unwrap()).unwrap();
        assert_eq!(entries.len(), 1, "{scope}");
        assert!(entries[0].text.contains("Added the widget") && entries[0].text.contains("status: done"));
        assert!(!entries[0].text.contains("owner: x"));
        assert!(!entries[0].text.contains(&secret()));
        assert_eq!(entries[0].kind, "job_report");
    }
    let calls = fake.calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .any(|argv| argv.get(2).map(String::as_str) == Some("reflect"))
    );
}

#[test]
fn session_context_carries_the_brain_snapshot() {
    let tmp = TempDir::new().unwrap();
    let deps = deps(&tmp, runner(false));
    let session = new_session(&deps);
    append(&deps, &session, "hello", "k");
    Brain::new(&deps, BrainScope::global())
        .retain("Always run cargo fmt", RetainKind::Fact, "test")
        .unwrap();
    let store = deps.open_store().unwrap();
    let context = session_context(&deps, &store, &session, None).unwrap();
    assert_eq!(context["brain"]["scope"], "global");
    assert!(context["brain"]["memory"].as_str().unwrap().contains("cargo fmt"));
}

/// A fake machine: `uv` appears only after the installer shell runs, and tools live in
/// `<home>/.local/bin` (not on PATH).
struct FakeUvHost {
    home: std::path::PathBuf,
    uv_present: Mutex<bool>,
    calls: Mutex<Vec<(Option<String>, Vec<String>)>>,
}

impl FakeUvHost {
    fn bin(&self, name: &str) -> std::path::PathBuf {
        self.home.join(".local").join("bin").join(name)
    }
    fn touch(&self, name: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.bin(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl CommandRunner for FakeUvHost {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CoreError> {
        self.calls.lock().unwrap().push((spec.shell.clone(), spec.argv.clone()));
        let ok = |text: &str| {
            Ok(CommandOutput {
                exit_code: Some(0),
                output: text.as_bytes().to_vec(),
                ..CommandOutput::default()
            })
        };
        let missing = || {
            Ok(CommandOutput {
                exit_code: Some(127),
                output: b"not found".to_vec(),
                ..CommandOutput::default()
            })
        };
        if let Some(shell) = &spec.shell {
            assert!(shell.contains("astral.sh/uv/install.sh"), "{shell}");
            self.touch("uv");
            *self.uv_present.lock().unwrap() = true;
            return ok("installed");
        }
        let program = spec.argv[0].clone();
        let name = std::path::Path::new(&program)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        match name.as_str() {
            "uv" if *self.uv_present.lock().unwrap() => {
                if spec.argv.get(1).map(String::as_str) == Some("tool")
                    && spec.argv.get(2).map(String::as_str) == Some("install")
                {
                    let pkg = spec.argv[3].strip_suffix("-ai").unwrap_or(&spec.argv[3]);
                    self.touch(if pkg == "hindsight-cli" { "hindsight" } else { pkg });
                    return ok("done");
                }
                ok("uv 0.5.0")
            }
            "hindsight-embed" | "hindsight" | "headroom" if self.bin(&name).exists() => {
                // `--version` unsupported, `--help` works.
                if spec.argv.get(1).map(String::as_str) == Some("--version") {
                    Ok(CommandOutput {
                        exit_code: Some(2),
                        output: b"unknown option".to_vec(),
                        ..CommandOutput::default()
                    })
                } else {
                    ok("usage: tool [OPTIONS]\n")
                }
            }
            _ => missing(),
        }
    }
}

fn uv_host(tmp: &TempDir) -> Arc<FakeUvHost> {
    Arc::new(FakeUvHost {
        home: tmp.path().join("home"),
        uv_present: Mutex::new(false),
        calls: Mutex::new(Vec::new()),
    })
}

fn deps_with(tmp: &TempDir, cmd: Arc<dyn CommandRunner>) -> Deps {
    let mut d = deps(tmp, runner(false));
    d.cmd = cmd;
    d
}

#[test]
fn brain_install_bootstraps_uv_and_resolves_local_bin() {
    let tmp = TempDir::new().unwrap();
    let host = uv_host(&tmp);
    let deps = deps_with(&tmp, host.clone());
    let sidecar = stackspirit_core::brain::sidecar::Sidecar::with_home(&deps, host.home.clone());
    let state = sidecar.install().expect("install");
    assert!(state.is_installed(), "{state:?}");
    let calls = host.calls.lock().unwrap().clone();
    assert!(
        calls.iter().any(|(shell, _)| shell.is_some()),
        "uv installer ran: {calls:?}"
    );
    let uv_install = calls
        .iter()
        .find(|(_, argv)| argv.get(1).map(String::as_str) == Some("tool"))
        .expect("tool install");
    assert_eq!(uv_install.1[0], host.bin("uv").to_string_lossy());
    assert_eq!(uv_install.1[3], "hindsight-embed");
}

#[test]
fn brain_install_skips_bootstrap_when_uv_is_in_local_bin() {
    let tmp = TempDir::new().unwrap();
    let host = uv_host(&tmp);
    host.touch("uv");
    *host.uv_present.lock().unwrap() = true;
    let deps = deps_with(&tmp, host.clone());
    let sidecar = stackspirit_core::brain::sidecar::Sidecar::with_home(&deps, host.home.clone());
    assert!(sidecar.install().unwrap().is_installed());
    assert!(host.calls.lock().unwrap().iter().all(|(shell, _)| shell.is_none()));
}

#[test]
fn headroom_install_bootstraps_uv_and_probes_with_help_fallback() {
    let tmp = TempDir::new().unwrap();
    let host = uv_host(&tmp);
    let deps = deps_with(&tmp, host.clone());
    let headroom = stackspirit_core::headroom::Headroom::with_home(&deps, host.home.clone());
    let status = headroom.install().expect("install");
    assert!(status.installed, "{status:?}");
    assert!(host.bin("uv").exists());
    assert!(host.calls.lock().unwrap().iter().any(|(shell, _)| shell.is_some()));
}

#[test]
fn uv_bootstrap_failure_is_reported() {
    struct Failing;
    impl CommandRunner for Failing {
        fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CoreError> {
            Ok(CommandOutput {
                exit_code: Some(if spec.shell.is_some() { 22 } else { 127 }),
                output: b"curl: (22) boom".to_vec(),
                ..CommandOutput::default()
            })
        }
    }
    let tmp = TempDir::new().unwrap();
    let deps = deps_with(&tmp, Arc::new(Failing));
    let sidecar = stackspirit_core::brain::sidecar::Sidecar::with_home(&deps, tmp.path().join("home"));
    let error = sidecar.install().unwrap_err();
    assert!(error.0.contains("automatic install failed"), "{error}");
}

#[test]
fn find_tool_searches_extra_dirs_after_path() {
    use stackspirit_core::brain::sidecar::{extra_bin_dirs, find_tool};
    let tmp = TempDir::new().unwrap();
    let host = uv_host(&tmp);
    host.touch("uv");
    let found = find_tool("uv", Some("/nonexistent".into()), Some(&host.home));
    assert_eq!(found, Some(host.bin("uv")));
    assert!(find_tool("nope", Some("/nonexistent".into()), Some(&host.home)).is_none());
    let dirs = extra_bin_dirs(Some(std::path::Path::new("/h")));
    assert!(dirs.contains(&"/h/.local/bin".into()) && dirs.contains(&"/h/.cargo/bin".into()));
    assert!(dirs.contains(&"/opt/homebrew/bin".into()));
}

/// Answers `hindsight-embed memory ...` with a rich box-drawn "Command Not Found" error.
struct NoCli;

impl CommandRunner for NoCli {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, CoreError> {
        let program = std::path::Path::new(&spec.argv[0])
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (code, out) = match (program.as_str(), spec.argv.get(1).map(String::as_str)) {
            ("hindsight-embed", Some("--version")) => (0, "hindsight-embed 0.4.0".to_owned()),
            ("hindsight-embed", Some("memory")) => (
                1,
                "\u{1b}[31m╭─ Error ─╮\u{1b}[0m\n│ Command Not Found │\n╰───╯".to_owned(),
            ),
            ("hindsight-embed", Some("profile")) => (0, "No profiles found".to_owned()),
            _ => (127, "not found".to_owned()),
        };
        Ok(CommandOutput {
            exit_code: Some(code),
            output: out.into_bytes(),
            ..CommandOutput::default()
        })
    }
}

#[test]
fn reflect_without_cli_or_profile_returns_a_clean_actionable_fallback() {
    let tmp = TempDir::new().unwrap();
    let deps = deps_with(&tmp, Arc::new(NoCli));
    let brain = Brain::new(&deps, BrainScope::global());
    brain
        .retain("Desktop uses Hindsight", RetainKind::Fact, "test")
        .unwrap();
    let out = brain.reflect().unwrap();
    assert_eq!(out["via"], "local");
    let reason = out["fallback_reason"].as_str().unwrap();
    assert!(reason.contains("hindsight"), "{reason}");
    assert!(!reason.contains('\u{1b}') && !reason.contains('╭'), "{reason}");
    let model = brain.mental_model().unwrap();
    assert!(model.contains("## Stable facts"), "{model}");
}

#[test]
fn strip_ansi_removes_escapes_and_box_drawing() {
    let clean =
        stackspirit_core::brain::sidecar::strip_ansi("\u{1b}[1;31m╭── Error ──╮\u{1b}[0m\n│ Command Not Found │\n╰──╯");
    assert_eq!(clean, "Error Command Not Found");
}

#[test]
fn graph_links_decisions_jobs_sessions_and_entities_and_highlights_a_query() {
    let tmp = TempDir::new().unwrap();
    let deps = deps(&tmp, runner(false));
    let brain = Brain::new(&deps, BrainScope::global());
    brain
        .retain(
            "Use blue green deploys on the VPS for ss-315",
            RetainKind::Decision,
            "test",
        )
        .unwrap();
    brain
        .retain(
            "Use blue green deploys on the VPS for ss-316",
            RetainKind::Decision,
            "test",
        )
        .unwrap();
    brain
        .retain(
            "Session abc12345 folded; Desktop calls crates/spirit-core",
            RetainKind::Compaction,
            "test",
        )
        .unwrap();
    brain
        .retain("Headroom compresses prompts", RetainKind::Fact, "test")
        .unwrap();
    let graph = brain.graph(None).unwrap();
    assert_eq!(graph.source, "local");
    assert_eq!(graph, brain.graph(None).unwrap(), "deterministic");
    let ids: Vec<&str> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
    for want in [
        "job:ss-315",
        "entity:vps",
        "entity:desktop",
        "session:abc12345",
        "entity:headroom",
    ] {
        assert!(ids.contains(&want), "{want} in {ids:?}");
    }
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.relation == stackspirit_core::brain::Relation::DecidedFor)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.relation == stackspirit_core::brain::Relation::FromSession)
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.relation == stackspirit_core::brain::Relation::Supersedes)
    );
    assert!(graph.nodes.iter().all(|n| !n.highlighted));

    let lit = brain.graph(Some("headroom")).unwrap();
    let on: Vec<&str> = lit
        .nodes
        .iter()
        .filter(|n| n.highlighted)
        .map(|n| n.id.as_str())
        .collect();
    assert!(on.contains(&"entity:headroom"), "{on:?}");
    assert!(!on.contains(&"job:ss-315"), "{on:?}");
}

// ---- default Hindsight model, provider sync, shim, doctor, auto-extract (ss-334) ----

mod model_sync {
    use super::*;
    use stackspirit_core::brain::model::{self, BrainModelChoice, ModelRef, ShimEndpoint, SyncLayer};
    use stackspirit_core::brain::shim::{ChatMessage, Completer, ShimServer};
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn keys(name: &str) -> Option<String> {
        (name == "DEEPSEEK_API_KEY").then(|| "ds-test-key-0001".to_owned())
    }

    #[test]
    fn direct_provider_sync_writes_endpoint_and_key_privately() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".hindsight");
        let outcome =
            model::sync_profile(&dir, &ModelRef::parse("deepseek/deepseek-chat").unwrap(), &keys, None).unwrap();
        assert!(matches!(&outcome.layer, SyncLayer::Direct { provider, key_env }
            if provider == "deepseek" && key_env.as_deref() == Some("DEEPSEEK_API_KEY")));
        let text = std::fs::read_to_string(dir.join("profiles/stackspirit.env")).unwrap();
        assert!(text.contains("HINDSIGHT_API_LLM_PROVIDER=openai"), "{text}");
        assert!(text.contains("HINDSIGHT_API_LLM_MODEL=deepseek-chat"));
        assert!(text.contains("HINDSIGHT_API_LLM_BASE_URL=https://api.deepseek.com/v1"));
        assert!(text.contains("HINDSIGHT_API_LLM_API_KEY=ds-test-key-0001"));
        // The outcome (what the AI/CLI prints) carries names only, never the key value.
        assert!(!serde_json::to_string(&outcome).unwrap().contains("ds-test-key-0001"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("profiles/stackspirit.env"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn every_direct_provider_has_wiring_and_ollama_needs_no_key() {
        for id in [
            "opencode",
            "deepseek",
            "google",
            "gemini",
            "openai",
            "anthropic",
            "openrouter",
            "groq",
            "ollama",
        ] {
            assert!(model::wiring_for(id).is_some(), "{id}");
        }
        let tmp = TempDir::new().unwrap();
        let outcome =
            model::sync_profile(tmp.path(), &ModelRef::parse("ollama/llama3").unwrap(), &|_| None, None).unwrap();
        assert!(matches!(outcome.layer, SyncLayer::Direct { key_env: None, .. }));
        assert!(ModelRef::parse("nomodel").is_err());
        assert_eq!(
            ModelRef::parse("openrouter/meta/llama-3").unwrap().model,
            "meta/llama-3"
        );
    }

    #[test]
    fn keyless_opencode_model_falls_back_to_the_warm_session_shim() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".hindsight");
        let model = ModelRef::parse("opencode/big-pickle").unwrap();
        let err = model::sync_profile(&dir, &model, &|_| None, None).unwrap_err();
        assert!(err.to_string().contains("brain shim"), "{err}");
        let shim = ShimEndpoint {
            base_url: "http://127.0.0.1:41800/v1".to_owned(),
            token: "shimtoken".to_owned(),
        };
        let outcome = model::sync_profile(&dir, &model, &|_| None, Some(&shim)).unwrap();
        assert!(matches!(outcome.layer, SyncLayer::WarmSession { .. }));
        let text = std::fs::read_to_string(dir.join("profiles/stackspirit.env")).unwrap();
        assert!(text.contains("HINDSIGHT_API_LLM_BASE_URL=http://127.0.0.1:41800/v1"));
        assert!(text.contains("HINDSIGHT_API_LLM_MODEL=opencode/big-pickle"));
        // With a key, the same model takes the fast direct path.
        let direct = model::sync_profile(&dir, &model, &|_| Some("zen-key".to_owned()), Some(&shim)).unwrap();
        assert!(matches!(direct.layer, SyncLayer::Direct { .. }));
    }

    #[test]
    fn default_model_prefers_the_free_opencode_model() {
        let available = vec!["deepseek/deepseek-chat".to_owned(), "opencode/grok-free".to_owned()];
        assert_eq!(model::default_model(&available), "opencode/grok-free");
        assert_eq!(model::default_model(&[]), model::DEFAULT_BRAIN_MODEL);
    }

    #[test]
    fn hand_made_hindsight_config_is_never_overwritten_and_local_only_keeps_it() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".hindsight");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("embed"), "HINDSIGHT_API_LLM_PROVIDER=groq\n").unwrap();
        let deps = deps(&tmp, runner(true));
        let brain = Brain::new(&deps, BrainScope::global());
        brain.apply_model(&dir, "deepseek/deepseek-chat", &keys).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("embed")).unwrap(),
            "HINDSIGHT_API_LLM_PROVIDER=groq\n"
        );
        assert!(dir.join("profiles/stackspirit.env").is_file());
        brain.use_local_only(&dir).unwrap();
        assert!(!dir.join("profiles/stackspirit.env").exists());
        assert!(dir.join("embed").is_file());
        assert_eq!(model::read_choice(&deps).unwrap(), Some(BrainModelChoice::LocalOnly));
    }

    struct Echo;
    impl Completer for Echo {
        fn complete(&self, messages: &[ChatMessage]) -> Result<String, CoreError> {
            Ok(format!("echo:{}", messages.last().unwrap().content))
        }
    }

    fn http(port: u16, request: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut out = String::new();
        stream.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn shim_serves_openai_chat_completions_with_a_bearer_token() {
        let server =
            ShimServer::start(0, "tok123".to_owned(), "opencode/big-pickle".to_owned(), Arc::new(Echo)).unwrap();
        let port = server.port();
        let body = r#"{"messages":[{"role":"user","content":"ping"}]}"#;
        let post = |auth: &str| {
            http(
                port,
                &format!(
                    "POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ),
            )
        };
        assert!(post("").starts_with("HTTP/1.1 401"));
        let ok = post("Authorization: Bearer tok123\r\n");
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("echo:ping"), "{ok}");
        let models = http(
            port,
            "GET /v1/models HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer tok123\r\n\r\n",
        );
        assert!(models.contains("opencode/big-pickle"), "{models}");
        server.stop();
    }

    #[test]
    fn model_set_and_doctor_repair_resolve_the_key_from_the_secrets_vault() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".hindsight");
        let deps = deps(&tmp, runner(true));
        let value = "ds-vault-key-9999";
        stackspirit_core::vault::write_secret(
            &deps,
            &stackspirit_protocol::SecretName::parse("DEEPSEEK_API_KEY").unwrap(),
            value,
        )
        .unwrap();
        // Hermetic: the key must come from the vault, not the process environment.
        assert!(std::env::var("DEEPSEEK_API_KEY").is_err());
        let lookup = |name: &str| model::env_or_vault_key(&deps, name);
        let brain = Brain::new(&deps, BrainScope::global());
        let outcome = brain.apply_model(&dir, "deepseek/deepseek-chat", &lookup).unwrap();
        assert!(matches!(&outcome.layer, SyncLayer::Direct { provider, key_env }
            if provider == "deepseek" && key_env.as_deref() == Some("DEEPSEEK_API_KEY")));
        let text = std::fs::read_to_string(dir.join("profiles/stackspirit.env")).unwrap();
        assert!(
            text.contains(&format!("HINDSIGHT_API_LLM_API_KEY={value}")),
            "profile lacks vault key"
        );
        assert!(!serde_json::to_string(&outcome).unwrap().contains(value));
        // Doctor --repair re-syncs the saved deepseek choice from the vault too.
        std::fs::remove_file(dir.join("profiles/stackspirit.env")).unwrap();
        let fixed = brain.doctor_in(Some(&dir), true, &lookup).unwrap();
        assert!(
            fixed.repaired.iter().any(|r| r.contains("deepseek/deepseek-chat")),
            "{fixed:?}"
        );
        assert!(!serde_json::to_string(&fixed).unwrap().contains(value));
        let text = std::fs::read_to_string(dir.join("profiles/stackspirit.env")).unwrap();
        assert!(text.contains(&format!("HINDSIGHT_API_LLM_API_KEY={value}")));
    }

    #[test]
    fn doctor_reports_degraded_then_repairs_to_the_default_model() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join(".hindsight");
        let deps = deps(&tmp, runner(true));
        let brain = Brain::new(&deps, BrainScope::global());
        let report = brain.doctor_in(Some(&dir), false, &keys).unwrap();
        assert_eq!(report.status, "degraded");
        assert_eq!(report.repair.as_deref(), Some("stackspirit brain doctor --repair"));
        assert!(report.checks.iter().any(|c| c.name == "brain-model" && !c.ok));
        // Repair with a key for the default Zen provider uses the direct path.
        let fixed = brain
            .doctor_in(Some(&dir), true, &|_| Some("zen-key".to_owned()))
            .unwrap();
        assert_eq!(fixed.status, "hindsight", "{fixed:?}");
        assert!(fixed.repaired.iter().any(|r| r.contains("opencode/big-pickle")));
        assert!(fixed.checks.iter().any(|c| c.name == "brain-model" && c.ok));
        brain.use_local_only(&dir).unwrap();
        assert_eq!(brain.doctor_in(Some(&dir), false, &keys).unwrap().status, "local_only");
    }
}

mod auto_extract {
    use super::*;
    use stackspirit_core::brain::extract::extract_candidates;
    use stackspirit_core::brain::handoff_extract;

    #[test]
    fn extracts_only_explicit_decisions_and_facts() {
        let text = "Some chatter\n#3 assistant: Decision: use blue green deploys for the API\n\
                    - Fact: the API listens on port 8080\n## Decisions\n- keep SQLite for the ledger\nrandom line\n## Notes\n- not durable at all here";
        let found = extract_candidates(text);
        let kinds: Vec<_> = found.iter().map(|c| (c.kind.as_str(), c.text.as_str())).collect();
        assert_eq!(
            kinds,
            vec![
                ("decision", "use blue green deploys for the API"),
                ("fact", "the API listens on port 8080"),
                ("decision", "keep SQLite for the ledger"),
            ]
        );
    }

    #[test]
    fn auto_extract_is_deduplicated_and_redacted() {
        let tmp = TempDir::new().unwrap();
        let deps = deps(&tmp, runner(false));
        let brain = Brain::new(&deps, BrainScope::global());
        let text = format!(
            "Decision: rotate the key {} weekly\nFact: the API listens on port 8080",
            secret()
        );
        let first = brain.auto_extract(&text, "test").unwrap();
        assert_eq!((first.retained, first.duplicates), (2, 0));
        let second = brain
            .auto_extract(&text.to_uppercase().replace("SK-ANT", "sk-ant"), "test")
            .unwrap();
        assert_eq!(second.retained, 0, "{second:?}");
        let entries = local::read_all(&deps, &BrainScope::global()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| !e.text.contains(&secret())));
        assert!(
            read_hot(&deps, &BrainScope::global())
                .unwrap()
                .decisions
                .contains("rotate the key")
        );
    }

    #[test]
    fn compaction_extracts_durable_entries_once() {
        let tmp = TempDir::new().unwrap();
        let deps = deps(&tmp, runner(false));
        let session = new_session(&deps);
        append(
            &deps,
            &session,
            "Decision: ship the desktop app before the web surface",
            "k0",
        );
        append(
            &deps,
            &session,
            "Fact: the engine sidecar is fetched by scripts/fetch-engine.mjs",
            "k1",
        );
        for index in 2..6 {
            append(&deps, &session, &format!("filler turn {index}"), &format!("k{index}"));
        }
        let store = deps.open_store().unwrap();
        let hook = pre_compact_hook(&deps, None);
        compact_session_rolling(&deps, &store, &session, 2, Some(&hook)).unwrap();
        let entries = local::read_all(&deps, &BrainScope::global()).unwrap();
        assert_eq!(entries.iter().filter(|e| e.kind == "decision").count(), 1);
        assert_eq!(entries.iter().filter(|e| e.kind == "fact").count(), 1);
        // The same statements arriving through a handoff are not duplicated.
        let summary = "Decision: ship the desktop app before the web surface";
        assert_eq!(handoff_extract(&deps, None, summary), 0);
        assert_eq!(
            handoff_extract(&deps, None, "Decision: cut the release from main only"),
            1
        );
        let entries = local::read_all(&deps, &BrainScope::global()).unwrap();
        assert_eq!(entries.iter().filter(|e| e.kind == "decision").count(), 2);
    }
}
