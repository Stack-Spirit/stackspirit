//! Hermetic tests for the Phase 1 chat writer/lease manager.
//!
//! Every test runs the checked-in fake `stackspirit` from `tests/fixtures/fake-stackspirit/` through
//! a private temporary `PATH` and `STACKSPIRIT_AGENT_HOME`. No test touches a real STACKSPIRIT home,
//! `~/.stackspirit`, `~/.stackspirit-agent`, the keychain, the network or a real engine. The fake
//! attaches to a local fake OpenCode server only when a send-gate test needs one.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde_json::{Value, json};

use spirit_core::engine::chat::{
    ChatAccess, ChatEngine, ChatModelTier, ChatModelView, ChatSessionId, ChatSessionLocation,
    ChatSessionState, ChatStartInput, ChatWriter, ChatWriterConfig, ChatWriterError,
    ChatWriterReason, ChatWriterState, ConnectedAgentCell, ConnectedAgentNode, LocalChatProvider,
    NodeLocality, StackspiritEndpointResolver, WriterTarget, classify_node_locality,
};
use spirit_core::error::{SpiritError, SpiritErrorCode};

const HOME_SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const OTHER_SESSION: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
const NATIVE: &str = "ses_fake_native";
const ENGINE_CREDENTIAL: &str = "fake-engine-credential";

static CANARY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn canary() -> String {
    let sequence = CANARY_SEQUENCE.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!(
        "fake-lease-canary-{}-{sequence}-{nanos}",
        std::process::id()
    )
}

/// Inherited `PATH` directories minus any that hold a host `stackspirit` or `stackspirit`, so a
/// host install cannot shadow the fake binary under test.
fn host_path_without_engines() -> Vec<PathBuf> {
    std::env::var_os("PATH")
        .map(|existing| {
            std::env::split_paths(&existing)
                .filter(|dir| !dir.join("stackspirit").exists())
                .collect()
        })
        .unwrap_or_default()
}

fn path_with(dir: &Path) -> std::ffi::OsString {
    let mut paths = vec![dir.to_path_buf()];
    paths.extend(host_path_without_engines());
    std::env::join_paths(paths).expect("join fake PATH")
}

async fn wait_until(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    predicate()
}

struct FakeStackspirit {
    /// Keeps the private temporary tree alive for the whole test.
    #[allow(dead_code)]
    dir: tempfile::TempDir,
    bin: PathBuf,
    state: PathBuf,
    canary: String,
}

impl FakeStackspirit {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fake stackspirit temp dir");
        let bin = dir.path().join("bin");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&bin).expect("fake bin dir");
        std::fs::create_dir_all(&state).expect("fake state dir");
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/fake-stackspirit/stackspirit");
        let binary = bin.join("stackspirit");
        // Symlink, never copy: writing an executable while sibling tests fork makes the
        // exec fail with ETXTBSY, which a probe would misreport as `NotHome`.
        std::os::unix::fs::symlink(&source, &binary).expect("link fake stackspirit");
        let canary = canary();
        let fake = Self {
            dir,
            bin,
            state,
            canary,
        };
        fake.write("mode", "attach-grant");
        fake.write("canary", &fake.canary);
        fake.write("session", HOME_SESSION);
        fake.write("native", NATIVE);
        fake.write("node", "fake-node");
        fake
    }

    fn write(&self, name: &str, value: &str) {
        std::fs::write(self.state.join(name), value).expect("write fake state");
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.state.join(name)).ok()
    }

    fn set_mode(&self, mode: &str) {
        self.write("mode", mode);
    }

    fn set_grant_variant(&self, variant: &str) {
        self.write("grant-variant", variant);
    }

    fn set_url(&self, url: &str) {
        self.write("url", url);
    }

    fn set_session(&self, session: &str) {
        self.write("session", session);
    }

    fn path(&self) -> std::ffi::OsString {
        path_with(&self.bin)
    }

    fn config(&self) -> ChatWriterConfig {
        ChatWriterConfig::new()
            .with_path_env(self.path())
            .with_agent_home(self.state.clone())
            .with_home_env(self.state.clone())
            .with_surface_dir(&self.dir.path().join("app"))
            .with_probe_timeout(Duration::from_secs(2))
            .with_attach_timeout(Duration::from_secs(10))
            .with_release_timeout(Duration::from_secs(2))
            .with_attach_drain_timeout(Duration::from_millis(300))
            .with_watch_interval(Duration::from_millis(25))
            .with_watch_retry_delay(Duration::from_millis(20))
    }

    fn resolver(&self) -> StackspiritEndpointResolver {
        StackspiritEndpointResolver::with_path_env(self.path())
            .with_agent_home(self.state.clone())
            .with_home_env(self.state.clone())
    }

    fn target(&self) -> WriterTarget {
        WriterTarget::new("global", ChatSessionId::Global, HOME_SESSION, NATIVE)
            .with_node(Some("fake-node".to_owned()))
    }

    fn argv(&self) -> Vec<Vec<String>> {
        let Ok(text) = std::fs::read_to_string(self.state.join("argv.log")) else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        let mut current = Vec::new();
        for line in text.lines() {
            if line == "CALL" {
                if !current.is_empty() {
                    calls.push(std::mem::take(&mut current));
                }
            } else if let Some(arg) = line.strip_prefix("ARG\t") {
                current.push(arg.to_owned());
            }
        }
        if !current.is_empty() {
            calls.push(current);
        }
        calls
    }

    fn attach_calls(&self) -> Vec<Vec<String>> {
        self.argv()
            .into_iter()
            .filter(|call| {
                call.iter().any(|arg| arg == "attach")
                    && !call.iter().any(|arg| arg == "--help")
                    && !call.iter().any(|arg| arg == "endpoint")
            })
            .collect()
    }

    fn attach_count(&self) -> u32 {
        self.read_number("attach-count")
    }

    fn watch_count(&self) -> u32 {
        self.read_number("watch-count")
    }

    fn read_number(&self, name: &str) -> u32 {
        std::fs::read_to_string(self.state.join(name))
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    }

    fn surface_ids(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("surface-ids.log"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// True once an explicit `orchestrator release` ran.
    fn released(&self) -> bool {
        self.state.join("released").exists()
    }

    /// True once the attach child saw stdin EOF and left (the lease stays, stale).
    fn left(&self) -> bool {
        self.state.join("left").exists()
    }

    /// The `activity <word>` lines the app wrote to the attach child's stdin.
    fn activity_lines(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("activity.log"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    fn stdin_open(&self) -> bool {
        self.state.join("stdin-open").exists()
    }

    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.state.join("attach-pid"))
            .ok()
            .and_then(|value| value.trim().parse().ok())
    }

    /// Asserts the canary token appears in no app-visible file.
    ///
    /// `canary` is the test's planted input, so it is the one state file excluded.
    fn assert_no_token_leak(&self, app_dir: &Path) {
        for path in files_under(app_dir) {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                !text.contains(&self.canary),
                "the canary token leaked into {}",
                path.display()
            );
        }
        for path in files_under(&self.state) {
            if path.file_name().is_some_and(|name| name == "canary") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                !text.contains(&self.canary),
                "the canary token leaked into {}",
                path.display()
            );
        }
    }
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            files.push(path);
        }
    }
    files
}

fn writer_for(fake: &FakeStackspirit) -> Arc<ChatWriter> {
    Arc::new(ChatWriter::new(fake.target(), fake.config()))
}

fn safe_view_json(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("serialize a safe view")
}

fn assert_safe_writer_view(value: &Value) {
    for forbidden in [
        "token",
        "surface_id",
        "url",
        "port",
        "native_session_id",
        "session_id",
        "epoch",
        "expires_at",
        "path",
        "Authorization",
        "http://",
        "127.0.0.1",
        "surf_fake_",
        "01ARZ",
    ] {
        assert!(
            !value.to_string().contains(forbidden),
            "a writer view leaked {forbidden}: {value}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_available_uses_the_home_fallback_and_never_spawns_an_attach() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(view.can_take_over);
    assert!(!view.can_release);
    assert_eq!(view.reason, None);
    assert_safe_writer_view(&safe_view_json(&view));
    assert_eq!(fake.attach_count(), 0);
    assert!(!fake.stdin_open());
    let calls = fake.argv();
    assert!(
        calls.iter().any(|call| call
            == &[
                "agent".to_owned(),
                "orchestrator".to_owned(),
                "endpoint".to_owned(),
                "global".to_owned(),
                "--json".to_owned()
            ]),
        "the agent command must be tried first: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| call
            == &[
                "orchestrator".to_owned(),
                "endpoint".to_owned(),
                "global".to_owned(),
                "--json".to_owned()
            ]),
        "the home fallback must run only after the agent has no local record: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| call
            == &[
                "orchestrator".to_owned(),
                "attach".to_owned(),
                "--help".to_owned()
            ]),
        "the capability probe must be read-only: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| call.iter().any(|arg| arg == "--node")),
        "--node must never be used: {calls:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_node_hosted_agent_document_is_unavailable() {
    let fake = FakeStackspirit::new();
    fake.set_mode("endpoint-node");
    let writer = writer_for(&fake);
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));
    assert!(!view.can_take_over);
    assert_eq!(fake.attach_count(), 0);
    assert!(
        !fake.argv().iter().any(|call| call
            == &[
                "orchestrator".to_owned(),
                "endpoint".to_owned(),
                "global".to_owned(),
                "--json".to_owned()
            ]),
        "a node agent document must not trigger the home fallback"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_node_hosted_home_metadata_is_unavailable() {
    let fake = FakeStackspirit::new();
    fake.set_mode("endpoint-home-node");
    let writer = writer_for(&fake);
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_stackspirit_too_old_when_attach_is_missing() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-old");
    let writer = writer_for(&fake);
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::StackspiritTooOld));
    assert_eq!(fake.attach_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_stopped_not_home_and_session_mismatch_are_typed() {
    for (mode, expected) in [
        ("endpoint-stopped", ChatWriterReason::OrchestratorStopped),
        ("not-home", ChatWriterReason::NotHome),
    ] {
        let fake = FakeStackspirit::new();
        fake.set_mode(mode);
        let writer = writer_for(&fake);
        let view = writer.probe().await;
        assert_eq!(view.state, ChatWriterState::Unavailable, "{mode}");
        assert_eq!(view.reason, Some(expected), "{mode}");
        assert_eq!(fake.attach_count(), 0, "{mode}");
    }

    let fake = FakeStackspirit::new();
    fake.set_session(OTHER_SESSION);
    let writer = writer_for(&fake);
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(
        view.reason,
        Some(ChatWriterReason::SessionMismatch),
        "argv={:?} mode={:?} session={:?} url={:?}",
        fake.argv(),
        fake.read("mode"),
        fake.read("session"),
        fake.read("url")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_free_attach_validates_reports_and_releases() {
    let fake = FakeStackspirit::new();
    let app = tempfile::tempdir().unwrap();
    let writer = writer_for(&fake);
    assert_eq!(writer.probe().await.state, ChatWriterState::Available);
    let view = writer
        .take_over(false)
        .await
        .expect("the fake attach grants");
    assert_eq!(view.state, ChatWriterState::Held);
    assert!(!view.can_take_over);
    assert!(view.can_release);
    assert_eq!(fake.attach_count(), 1);
    assert!(
        wait_until(|| fake.stdin_open(), Duration::from_secs(1)).await,
        "the child must hold stdin open"
    );
    let calls = fake.attach_calls();
    assert_eq!(calls.len(), 1);
    assert!(
        !calls[0].iter().any(|arg| arg == "--takeover"),
        "a free attach must not pass --takeover: {calls:?}"
    );
    assert!(
        !calls[0].iter().any(|arg| arg == "--node"),
        "--node must never be used: {calls:?}"
    );
    assert_eq!(
        calls[0].iter().filter(|arg| *arg == "--holder").count(),
        1,
        "the holder is passed exactly once"
    );
    assert!(
        calls[0]
            .windows(2)
            .any(|pair| pair[0] == "--holder" && pair[1] == "stackspirit"),
        "the holder must be the fixed stackspirit name: {calls:?}"
    );

    let value = safe_view_json(&view);
    assert_safe_writer_view(&value);
    let available = safe_view_json(&writer.probe().await);
    assert_eq!(
        available["state"], "held",
        "a probe must not disturb a held lease"
    );
    assert!(!format!("{writer:?}").contains(&fake.canary));
    assert!(!format!("{view:?}").contains(&fake.canary));
    fake.assert_no_token_leak(app.path());

    let released = writer.release().await;
    assert_eq!(released.state, ChatWriterState::Available);
    assert!(!released.can_release);
    assert!(
        wait_until(|| fake.released(), Duration::from_secs(2)).await,
        "the child must observe stdin EOF and write its release marker"
    );
    assert!(
        wait_until(|| !fake.stdin_open(), Duration::from_secs(2)).await,
        "the child must clear its stdin-open marker"
    );
    fake.assert_no_token_leak(app.path());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_attach_child_environment_has_no_inherited_secrets() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    let environment = fake
        .read("attach-env.log")
        .expect("the fake attach records its environment");
    assert!(environment.contains("PATH="));
    assert!(environment.contains("STACKSPIRIT_AGENT_HOME="));
    for inherited in [
        "CARGO_MANIFEST_DIR=",
        "OPENCODE_AUTH_CONTENT=",
        "OPENAI_API_KEY=",
        "ANTHROPIC_API_KEY=",
        "STACKSPIRIT_TOKEN=",
    ] {
        assert!(
            !environment.contains(inherited),
            "the attach child inherited a non-allow-listed variable: {inherited}"
        );
    }
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn take_over_after_confirmation_passes_takeover() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    let view = writer.take_over(true).await.unwrap();
    assert_eq!(view.state, ChatWriterState::Held);
    let calls = fake.attach_calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].iter().any(|arg| arg == "--takeover"));
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_take_over_returns_held_and_spawns_once() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    let first = writer.take_over(false).await.unwrap();
    let second = writer.take_over(false).await.unwrap();
    assert_eq!(first.state, ChatWriterState::Held);
    assert_eq!(second.state, ChatWriterState::Held);
    assert_eq!(fake.attach_count(), 1, "a duplicate must not spawn a child");
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grant_validation_releases_and_rejects_every_bad_shape() {
    let variants = [
        ("wrong-session", ChatWriterError::SessionMismatch),
        ("wrong-native", ChatWriterError::SessionMismatch),
        ("non-loopback", ChatWriterError::GrantRejected),
        ("no-auth", ChatWriterError::GrantRejected),
        ("read-only", ChatWriterError::GrantRejected),
        ("wrong-surface", ChatWriterError::GrantRejected),
        ("other-app", ChatWriterError::HarnessNotWired),
        ("malformed", ChatWriterError::AttachFailed),
    ];
    for (variant, expected) in variants {
        let fake = FakeStackspirit::new();
        fake.set_grant_variant(variant);
        let app = tempfile::tempdir().unwrap();
        let writer = writer_for(&fake);
        writer.probe().await;
        let error = writer
            .take_over(false)
            .await
            .expect_err("a bad grant must not be accepted");
        assert_eq!(error, expected, "{variant}");
        assert_eq!(
            writer.view().state,
            ChatWriterState::Unavailable,
            "{variant} must not leave a writer state"
        );
        assert!(
            wait_until(
                || fake.left() || fake.pid().is_none(),
                Duration::from_secs(2)
            )
            .await,
            "{variant} must release the attach child"
        );
        let rendered = format!("{} {:?}", error.spirit().message, error.spirit().hint);
        assert!(
            !rendered.contains(&fake.canary),
            "{variant} leaked the token into an error"
        );
        assert!(rendered.contains("chat_") || rendered.contains("harness_"));
        fake.assert_no_token_leak(app.path());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_conflict_keeps_the_action_available() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-conflict");
    let writer = writer_for(&fake);
    writer.probe().await;
    let error = writer
        .take_over(false)
        .await
        .expect_err("a conflict is not a grant");
    assert_eq!(error, ChatWriterError::AttachConflict);
    assert_eq!(writer.view().state, ChatWriterState::Available);
    assert!(writer.view().can_take_over);
    assert!(error.spirit().message.contains("chat_takeover_conflict"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_node_refusal_is_typed_and_unavailable() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-node");
    let writer = writer_for(&fake);
    writer.probe().await;
    let error = writer
        .take_over(false)
        .await
        .expect_err("a node refusal is not a grant");
    assert_eq!(error, ChatWriterError::AttachRefused);
    let view = writer.view();
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::AttachRefused));
    assert!(!view.can_take_over);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_usage_exit_is_classified_without_reading_stderr() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-usage");
    let writer = writer_for(&fake);
    writer.probe().await;
    let error = writer
        .take_over(false)
        .await
        .expect_err("a usage error is not a grant");
    assert_eq!(error, ChatWriterError::StackspiritTooOld);
    let rendered = format!("{} {:?}", error.spirit().message, error.spirit().hint);
    assert!(
        !rendered.contains("holder"),
        "raw stderr must not be rendered: {rendered}"
    );
    assert!(writer.view().state == ChatWriterState::Unavailable);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_timeout_is_typed_and_leaves_no_child() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-hang");
    let writer = Arc::new(ChatWriter::new(
        fake.target(),
        fake.config()
            .with_attach_timeout(Duration::from_millis(150)),
    ));
    writer.probe().await;
    let error = writer
        .take_over(false)
        .await
        .expect_err("no grant must time out");
    assert_eq!(error, ChatWriterError::AttachTimeout);
    assert_eq!(writer.view().state, ChatWriterState::Available);
    assert!(error.spirit().message.contains("chat_takeover_failed"));
    assert!(
        wait_until(|| fake.pid().is_none(), Duration::from_secs(2)).await,
        "the hung child must be reaped"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unexpected_child_exit_is_lost_and_not_retried() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-crash");
    let writer = writer_for(&fake);
    writer.probe().await;
    let _ = writer.take_over(false).await;
    assert!(
        wait_until(
            || writer.view().state == ChatWriterState::Lost,
            Duration::from_secs(2)
        )
        .await,
        "an exited attach child must flip the writer to lost"
    );
    assert_eq!(writer.view().reason, Some(ChatWriterReason::LeaseLost));
    assert!(!writer.view().can_release);
    assert_eq!(fake.attach_count(), 1, "the manager must not auto-retry");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_watcher_keeps_a_live_lease_and_flips_a_replaced_one() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    writer.start_watcher();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(writer.view().state, ChatWriterState::Held);

    fake.set_mode("endpoint-other");
    assert!(
        wait_until(
            || writer.view().state == ChatWriterState::Lost,
            Duration::from_secs(2)
        )
        .await,
        "the watcher must notice another owner"
    );
    assert_eq!(writer.view().reason, Some(ChatWriterReason::LeaseLost));
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await,
        "a lost lease must reap the attach child"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_lease_is_lost_and_requires_a_new_attach() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    fake.write("owner-state", "stale");
    let view = writer.check_lease().await;
    assert_eq!(view.state, ChatWriterState::Lost);
    assert_eq!(view.reason, Some(ChatWriterReason::LeaseLost));
    assert!(!view.can_release);
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await,
        "a stale lease must reap its child"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_watch_failure_is_retried_and_two_are_terminal() {
    let fake = FakeStackspirit::new();
    fake.set_mode("watch-once-fail");
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    let view = writer.check_lease().await;
    assert_eq!(view.state, ChatWriterState::Held);
    assert!(fake.watch_count() >= 2, "the transient failure is retried");
    let _ = writer.release().await;

    let fake = FakeStackspirit::new();
    fake.set_mode("watch-always-fail");
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    let view = writer.check_lease().await;
    assert_eq!(view.state, ChatWriterState::Lost);
    assert_eq!(view.reason, Some(ChatWriterReason::LeaseLost));
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_then_new_takeover_gets_a_new_surface_and_token() {
    let fake = FakeStackspirit::new();
    let app = tempfile::tempdir().unwrap();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    let first = writer.release().await;
    assert_eq!(first.state, ChatWriterState::Available);
    writer.take_over(false).await.unwrap();
    let ids = fake.surface_ids();
    assert_eq!(ids.len(), 2, "each attach must use one new surface");
    assert_ne!(ids[0], ids[1], "a reissue must not reuse the old surface");
    assert_eq!(fake.attach_count(), 2);
    fake.assert_no_token_leak(app.path());
    let _ = writer.release().await;
}

/// Home VPS -> this Mac -> Home VPS: a confirmed takeover replaces the active surface,
/// the release hands the session back to the home (Available again, no child left), and a
/// later takeover starts a fresh surface rather than reusing the old lease.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_takeover_then_hand_back_to_home_switches_surface_cleanly() {
    let fake = FakeStackspirit::new();
    let app = tempfile::tempdir().unwrap();
    let writer = writer_for(&fake);
    assert_eq!(writer.probe().await.state, ChatWriterState::Available);

    let held = writer.take_over(true).await.expect("confirmed takeover");
    assert_eq!(held.state, ChatWriterState::Held);
    assert!(held.can_release);
    let calls = fake.attach_calls();
    assert!(
        calls[0].iter().any(|arg| arg == "--takeover"),
        "a confirmed switch must replace the active surface: {calls:?}"
    );

    let handed_back = writer.release().await;
    assert_eq!(handed_back.state, ChatWriterState::Available);
    assert!(!handed_back.can_release);
    assert!(
        wait_until(|| fake.released(), Duration::from_secs(2)).await,
        "the hand back must release the Mac's lease"
    );

    writer.take_over(false).await.expect("take over again");
    let ids = fake.surface_ids();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1], "the second switch must use a new surface");
    fake.assert_no_token_leak(app.path());
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_writer_releases_the_child_without_blocking() {
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    assert!(
        wait_until(|| fake.pid().is_some(), Duration::from_secs(1)).await,
        "the attach pid is recorded"
    );
    let pid = fake.pid().expect("the attach pid is recorded");
    drop(writer);
    let released = wait_until(|| fake.left(), Duration::from_secs(8)).await;
    assert!(
        released,
        "drop must close stdin and let the child release (stdin_open={}, pid={:?}, pid_alive={}, hold_start={:?}, hold_eof={:?})",
        fake.stdin_open(),
        fake.pid(),
        fake.pid()
            .is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists()),
        std::fs::read_to_string(fake.state.join("hold-start-at")).ok(),
        std::fs::read_to_string(fake.state.join("hold-eof-at")).ok()
    );
    if cfg!(target_os = "linux") {
        assert!(
            wait_until(
                || !Path::new(&format!("/proc/{pid}")).exists(),
                Duration::from_secs(4)
            )
            .await,
            "no attach process may remain"
        );
    }
}

// ---------------------------------------------------------------------------
// Local send gate
// ---------------------------------------------------------------------------

fn model() -> ChatModelView {
    ChatModelView {
        id: "opencode/big-pickle".to_owned(),
        label: "Big Pickle".to_owned(),
        provider: "opencode".to_owned(),
        tier: ChatModelTier::Included,
        context_tokens: Some(128_000),
        variants: None,
    }
}

struct PanicEngine;

#[async_trait]
impl ChatEngine for PanicEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        panic!("a global/project writer test must never start the bundled engine");
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        panic!("a global/project writer test must not copy the setup model");
    }

    /// An orchestrator view reads the catalog (never the setup selection); empty here.
    fn available_models(&self) -> Vec<ChatModelView> {
        Vec::new()
    }
}

struct SetupEngine {
    port: u16,
}

#[async_trait]
impl ChatEngine for SetupEngine {
    async fn ensure_ready(&self) -> Result<u16, SpiritError> {
        Ok(self.port)
    }

    fn selected_model(&self) -> Option<ChatModelView> {
        Some(model())
    }
}

fn global_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Global,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

fn setup_input() -> ChatStartInput {
    ChatStartInput {
        session: ChatSessionId::Setup,
        project: None,
        location: ChatSessionLocation::Local,
        resume: None,
    }
}

#[derive(Clone)]
struct RequestRecord {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct ServerState {
    expected_auth: Option<String>,
    sessions: HashMap<String, Vec<Value>>,
    requests: Vec<RequestRecord>,
    next_session: usize,
    assistant_text: String,
    /// Emulates OpenCode 2.x: HTML on unprefixed paths, `{data}` JSON under `/api`.
    api_mode: bool,
}

struct FakeEngine {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeEngine {
    fn new(expected_auth: Option<String>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake engine");
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake engine");
        let port = listener.local_addr().expect("fake engine addr").port();
        let mut sessions = HashMap::new();
        sessions.insert(
            NATIVE.to_owned(),
            vec![json!({
                "info": {"id": "msg_welcome", "role": "assistant", "sessionID": NATIVE,
                         "time": {"created": 1000}},
                "parts": [{"type": "text", "text": "Welcome back"}],
            })],
        );
        let state = Arc::new(Mutex::new(ServerState {
            expected_auth,
            sessions,
            requests: Vec::new(),
            next_session: 1,
            assistant_text: "Hello world".to_owned(),
            api_mode: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || serve(listener, thread_state, thread_stop));
        Self {
            port,
            state,
            stop,
            thread: Some(handle),
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn requests(&self) -> Vec<RequestRecord> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requests
            .clone()
    }

    /// Switches to a 2.x host whose log holds one v2 assistant turn on `model`.
    fn set_v2_log(&self, provider: &str, model: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.api_mode = true;
        state.sessions.insert(
            NATIVE.to_owned(),
            vec![json!({
                "type": "assistant", "id": "msg_a1", "agent": "build",
                "model": {"id": model, "providerID": provider},
                "content": [{"type": "text", "text": "hi"}],
                "time": {"created": 1000},
            })],
        );
    }

    fn created_sessions(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_session
            .saturating_sub(1)
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn serve(listener: TcpListener, state: Arc<Mutex<ServerState>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let state = Arc::clone(&state);
                thread::spawn(move || handle_connection(stream, state));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return,
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<RequestRecord> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    let header_end = loop {
        if let Some(position) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Some(RequestRecord {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn handle_connection(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let path = request.path.split('?').next().unwrap_or(&request.path);
    let auth_ok = {
        let state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .expected_auth
            .as_ref()
            .is_none_or(|expected| request.headers.get("authorization") == Some(expected))
    };
    if !auth_ok {
        write_json(&mut stream, 401, &json!({"error": "auth"}));
        return;
    }
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requests
        .push(request.clone());
    let api_mode = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .api_mode;
    let mut path = path;
    if api_mode && path != "/api/session" && path != "/global/health" {
        if let Some(rest) = path.strip_prefix("/api") {
            path = rest;
        } else {
            let html = b"<!doctype html><html></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                html.len()
            );
            let _ = stream.write_all(html);
            return;
        }
    }
    match (request.method.as_str(), path) {
        ("GET", "/global/health") => {
            write_json(
                &mut stream,
                200,
                &json!({"healthy": true, "version": "1.19.5"}),
            );
        }
        ("GET", "/session") => {
            write_json(&mut stream, 200, &json!({"data": []}));
        }
        ("GET", "/api/session") => {
            write_json(&mut stream, 200, &json!({"data": []}));
        }
        ("POST", "/session") => {
            let id = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let id = format!("ses_created_{}", state.next_session);
                state.next_session = state.next_session.saturating_add(1);
                state.sessions.insert(id.clone(), Vec::new());
                id
            };
            write_json(&mut stream, 200, &json!({"id": id, "title": "Chat"}));
        }
        ("GET", "/event") => {
            write_json(&mut stream, 404, &json!({}));
        }
        _ => handle_session_route(&mut stream, &state, &request.method, path, &request.body),
    }
}

fn handle_session_route(
    stream: &mut TcpStream,
    state: &Arc<Mutex<ServerState>>,
    method: &str,
    path: &str,
    body: &str,
) {
    let api_mode = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .api_mode;
    let Some(rest) = path.strip_prefix("/session/") else {
        write_json(stream, 404, &json!({}));
        return;
    };
    if let Some(id) = rest.strip_suffix("/model") {
        // OpenCode 2.x `POST /api/session/:id/model`: 204 and a `model-switched` item.
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let model = parsed.get("model").cloned().unwrap_or(Value::Null);
        let valid = method == "POST"
            && model.get("id").and_then(Value::as_str).is_some()
            && model.get("providerID").and_then(Value::as_str).is_some();
        if !valid {
            write_json(stream, 400, &json!({"message": "Missing key model"}));
            return;
        }
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(log) = state.sessions.get_mut(id) else {
            drop(state);
            write_json(stream, 404, &json!({}));
            return;
        };
        log.push(json!({
            "type": "model-switched", "id": "msg_switch",
            "time": {"created": now_ms()}, "model": model,
        }));
        drop(state);
        let _ = write!(
            stream,
            "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.flush();
        return;
    }
    if let Some(id) = rest.strip_suffix("/message") {
        if method == "POST" {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let Some(user_id) = parsed.get("messageID").and_then(Value::as_str) else {
                write_json(
                    stream,
                    400,
                    &json!({"name": "BadRequest", "data": {"message": "missing messageID"}}),
                );
                return;
            };
            let user_id = user_id.to_owned();
            let text = parsed
                .get("parts")
                .and_then(Value::as_array)
                .and_then(|parts| {
                    parts
                        .iter()
                        .find(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                })
                .and_then(|part| part.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let (exists, assistant_text) = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let exists = state.sessions.contains_key(id);
                if exists {
                    if let Some(log) = state.sessions.get_mut(id) {
                        log.push(json!({
                            "info": {"id": user_id, "role": "user", "sessionID": id,
                                     "time": {"created": now_ms()}},
                            "parts": [{"type": "text", "text": text}],
                        }));
                    }
                }
                (exists, state.assistant_text.clone())
            };
            if !exists {
                write_json(stream, 404, &json!({}));
                return;
            }
            let assistant = json!({
                "info": {"id": "msg_assistant", "role": "assistant", "sessionID": id,
                         "time": {"created": now_ms()}},
                "parts": [{"type": "text", "text": assistant_text}],
            });
            if let Some(log) = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .sessions
                .get_mut(id)
            {
                log.push(assistant.clone());
            }
            write_json(stream, 200, &assistant);
            return;
        }
        let messages = {
            let state = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.sessions.get(id).cloned()
        };
        match messages {
            Some(messages) if api_mode => write_json(stream, 200, &json!({ "data": messages })),
            Some(messages) => write_json(stream, 200, &Value::Array(messages)),
            None => write_json(stream, 404, &json!({})),
        }
        return;
    }
    if method != "GET" {
        write_json(stream, 405, &json!({}));
        return;
    }
    let exists = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sessions
        .contains_key(rest);
    if exists {
        write_json(stream, 200, &json!({"id": rest, "title": "Chat"}));
    } else {
        write_json(stream, 404, &json!({}));
    }
}

fn write_json(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let _ = write!(
        stream,
        "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}

fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let value = (first << 16) | (second << 8) | third;
        output.push(TABLE[((value >> 18) & 63) as usize] as char);
        output.push(TABLE[((value >> 12) & 63) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

fn expected_auth() -> String {
    format!(
        "Basic {}",
        base64(format!("opencode:{ENGINE_CREDENTIAL}").as_bytes())
    )
}

fn provider_with_writer(
    fake: &FakeStackspirit,
    engine: Arc<dyn ChatEngine>,
    workspace: &Path,
) -> LocalChatProvider {
    LocalChatProvider::new(engine, workspace.to_path_buf())
        .with_endpoint_resolver(Arc::new(fake.resolver()))
        .with_chat_writer(fake.config())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_only_orchestrator_send_is_chat_read_only() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.state, ChatSessionState::Ready);
    assert_eq!(view.location, ChatSessionLocation::Local);
    assert_eq!(view.access, ChatAccess::ReadOnly);
    let writer = view.writer.expect("the writer view is present");
    assert_eq!(writer.state, ChatWriterState::Available);
    assert!(writer.can_take_over);
    let value = safe_view_json(&view);
    for forbidden in [
        "\"surface_id\"",
        "\"native_session_id\"",
        "\"url\"",
        "\"port\"",
        "\"token\"",
        "http://",
        "127.0.0.1",
    ] {
        assert!(
            !value.to_string().contains(forbidden),
            "session view leaked {forbidden}"
        );
    }

    let error = provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .expect_err("a read-only orchestrator must not send");
    assert_eq!(error.code, SpiritErrorCode::Refused);
    assert!(error.message.contains("chat_read_only"));
    assert!(
        !engine
            .requests()
            .iter()
            .any(|request| request.method == "POST" && request.path.ends_with("/message")),
        "no turn may reach the engine before this app holds the lease"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_orchestrator_sends_with_the_grant_endpoint_then_releases() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let app = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.access, ChatAccess::ReadOnly);
    let held = provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .expect("the fake attach grants");
    assert_eq!(held.access, ChatAccess::Owner);
    assert_eq!(
        held.writer.expect("the writer view").state,
        ChatWriterState::Held
    );
    assert_eq!(fake.attach_count(), 1);

    let receipt = provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .expect("a held orchestrator sends");
    assert!(receipt.accepted);
    assert!(
        wait_until(
            || engine
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path.ends_with("/message")),
            Duration::from_secs(2)
        )
        .await,
        "the turn must reach the grant endpoint"
    );
    let expected = expected_auth();
    let sent = engine
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path.ends_with("/message"))
        .expect("the turn must reach the grant endpoint");
    assert_eq!(
        sent.headers.get("authorization").map(String::as_str),
        Some(expected.as_str())
    );
    assert!(
        sent.body.contains("Hello?"),
        "the user text must be sent through the chat path"
    );
    fake.assert_no_token_leak(app.path());

    let released = provider
        .release_writer(&ChatSessionId::Global)
        .await
        .expect("release is idempotent");
    assert_eq!(released.access, ChatAccess::ReadOnly);
    assert_eq!(
        released.writer.expect("the writer view").state,
        ChatWriterState::Available
    );
    assert!(
        wait_until(|| fake.released(), Duration::from_secs(2)).await,
        "release must close stdin and let the fake child exit"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pre_send_watch_rejects_a_lease_taken_by_another_surface() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    provider.start(&global_input()).await.unwrap();
    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .unwrap();
    fake.set_mode("endpoint-other");
    let error = provider
        .send(&ChatSessionId::Global, "Hello?")
        .await
        .expect_err("a replaced lease must reject the turn");
    assert_eq!(error.code, SpiritErrorCode::Refused);
    assert!(error.message.contains("chat_read_only"));
    let writer = provider
        .writer_view(&ChatSessionId::Global)
        .await
        .expect("the writer view");
    assert_eq!(writer.state, ChatWriterState::Lost);
    assert_eq!(writer.reason, Some(ChatWriterReason::LeaseLost));
    assert!(!writer.can_release);
    assert!(
        wait_until(
            || fake.left() || fake.pid().is_none(),
            Duration::from_secs(2)
        )
        .await
    );
    let refreshed = provider.attach(&ChatSessionId::Global).await.unwrap();
    assert_eq!(refreshed.access, ChatAccess::ReadOnly);
    assert_eq!(
        refreshed
            .ownership
            .and_then(|owner| owner.holder)
            .as_deref(),
        Some("other-writer"),
        "a reattach must name the surface that replaced the lease"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_takeover_is_harness_not_wired_and_spawns_no_child() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(None);
    let workspace = tempfile::tempdir().unwrap();
    let provider = LocalChatProvider::new(
        Arc::new(SetupEngine {
            port: engine.port(),
        }),
        workspace.path().to_path_buf(),
    )
    .with_chat_writer(fake.config());

    let view = provider.start(&setup_input()).await.unwrap();
    assert_eq!(view.access, ChatAccess::Owner);
    assert!(
        view.writer.is_none(),
        "setup is app-owned and has no writer"
    );
    let receipt = provider
        .send(&ChatSessionId::Setup, "Hello?")
        .await
        .unwrap();
    assert!(receipt.accepted);
    assert!(
        wait_until(
            || engine
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path.ends_with("/message")),
            Duration::from_secs(2)
        )
        .await,
        "the setup chat must keep its app-owned send path"
    );
    let error = provider
        .take_over(&ChatSessionId::Setup, false)
        .await
        .expect_err("setup is not a STACKSPIRIT writer session");
    assert!(error.message.contains("harness_not_wired"));
    assert_eq!(fake.attach_count(), 0);
    assert_eq!(engine.created_sessions(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_backed_project_keeps_its_send_path_and_rejects_takeover() {
    let fake = FakeStackspirit::new();
    fake.set_mode("not-home");
    let engine = FakeEngine::new(None);
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspaces/setup");
    let provider = provider_with_writer(
        &fake,
        Arc::new(SetupEngine {
            port: engine.port(),
        }),
        &workspace,
    );

    let view = provider
        .provision_orchestrator("stackspirit")
        .await
        .expect("the bundled-engine fallback opens");
    let session = ChatSessionId::Project("stackspirit".to_owned());
    assert_eq!(view.session, session);
    assert_eq!(view.access, ChatAccess::Owner);
    assert!(view.writer.is_none(), "the fallback is app-owned");
    let receipt = provider.send(&session, "Hello?").await.unwrap();
    assert!(receipt.accepted);
    assert!(
        wait_until(
            || engine
                .requests()
                .iter()
                .any(|request| request.method == "POST" && request.path.ends_with("/message")),
            Duration::from_secs(2)
        )
        .await,
        "an engine-backed project keeps its send path"
    );
    let error = provider
        .take_over(&session, false)
        .await
        .expect_err("an engine-backed project has no STACKSPIRIT lease");
    assert!(error.message.contains("harness_not_wired"));
    assert_eq!(fake.attach_count(), 0);
}

#[test]
fn attach_budget_is_a_hard_fifteen_seconds() {
    assert_eq!(
        spirit_core::engine::chat::writer::ATTACH_TIMEOUT,
        Duration::from_secs(15)
    );
}

// ---------------------------------------------------------------------------------------
// Co-located node-hosted orchestrators (SS-237): takeable through the local agent.
// ---------------------------------------------------------------------------------------

fn colocated_writer(
    fake: &FakeStackspirit,
    connected: Option<ConnectedAgentNode>,
) -> Arc<ChatWriter> {
    Arc::new(ChatWriter::new(
        fake.target(),
        fake.config().with_connected_agent(connected),
    ))
}

#[test]
fn locality_comes_from_the_connected_host_profile_and_the_endpoint_node() {
    use spirit_core::host::{HostDraft, HostKeyPin, HostProfile, NewHostProfile};
    use spirit_core::ssh::SshTarget;
    use spirit_core::time::Timestamp;

    let profile = |host: &str| {
        HostProfile::create(
            NewHostProfile {
                draft: HostDraft {
                    label: "h".to_owned(),
                    ssh: SshTarget::new("owner", host, 22).unwrap(),
                    identity_file: None,
                    stackspirit_home: None,
                    default_project: None,
                },
                host_key: HostKeyPin {
                    algorithm: "ssh-ed25519".to_owned(),
                    sha256: "SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789ABCDEFG".to_owned(),
                    pinned_at: Timestamp::parse("2026-11-14T12:00:00.000Z").unwrap(),
                },
            },
            Timestamp::now(),
        )
        .unwrap()
    };
    // A profile that points at this machine names a local agent node.
    let local = ConnectedAgentNode::from_profile(&profile("127.0.0.1"), "macbook");
    assert_eq!(
        classify_node_locality(Some(&local), Some("macbook")),
        NodeLocality::CoLocated
    );
    assert_eq!(
        classify_node_locality(Some(&local), Some("vps-2")),
        NodeLocality::RemoteNode
    );
    // The same node name behind a remote SSH target is a remote node.
    let remote = ConnectedAgentNode::from_profile(&profile("192.0.2.10"), "macbook");
    assert_eq!(
        classify_node_locality(Some(&remote), Some("macbook")),
        NodeLocality::RemoteNode
    );
    assert_eq!(
        classify_node_locality(None, Some("macbook")),
        NodeLocality::RemoteNode
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn colocated_node_endpoint_is_available_and_offers_takeover() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(view.can_take_over);
    assert!(!view.can_release);
    assert_eq!(view.reason, None);
    assert_safe_writer_view(&safe_view_json(&view));
    assert_eq!(fake.attach_count(), 0, "a probe never attaches");
    let calls = fake.argv();
    assert!(
        calls.iter().any(|call| call
            == &[
                "agent".to_owned(),
                "orchestrator".to_owned(),
                "attach".to_owned(),
                "--help".to_owned()
            ]),
        "the co-located capability probe uses the agent command: {calls:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_node_endpoint_keeps_node_hosted() {
    // The agent reports a live node endpoint, but its node is not the connected one.
    for connected in [Some(ConnectedAgentNode::local("some-other-node")), None] {
        let fake = FakeStackspirit::new();
        fake.set_mode("attach-colocated");
        let writer = colocated_writer(&fake, connected);
        let view = writer.probe().await;
        assert_eq!(view.state, ChatWriterState::Unavailable);
        assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));
        assert!(!view.can_take_over);
        assert_eq!(fake.attach_count(), 0);
        let error = writer.take_over(false).await.unwrap_err();
        assert_eq!(error, ChatWriterError::NodeHosted, "no fake success");
        assert_eq!(fake.attach_count(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_connected_agent_slot_turns_takeover_on_and_off_without_rebuilding() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    let cell = ConnectedAgentCell::default();
    let writer = Arc::new(ChatWriter::new(
        fake.target(),
        fake.config().with_connected_agent_cell(cell.clone()),
    ));

    // No agent connected yet: node-hosted, read-only.
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));
    assert!(!view.can_take_over);

    // The local agent connects and reports the endpoint's node: the same writer offers it.
    cell.set(Some(ConnectedAgentNode::local("fake-node")));
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(view.can_take_over);

    // A different node after re-pairing: no takeover.
    cell.set(Some(ConnectedAgentNode::local("some-other-node")));
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));

    // Disconnect clears it.
    cell.set(Some(ConnectedAgentNode::local("fake-node")));
    assert!(writer.probe().await.can_take_over);
    cell.set(None);
    let view = writer.probe().await;
    assert!(!view.can_take_over);
    assert_eq!(view.reason, Some(ChatWriterReason::NodeHosted));
    assert_eq!(fake.attach_count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn colocated_takeover_uses_the_agent_attach_without_a_holder_or_token() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    writer.probe().await;
    let held = writer.take_over(false).await.expect("co-located takeover");
    assert_eq!(held.state, ChatWriterState::Held);
    assert!(held.can_release);
    assert_safe_writer_view(&safe_view_json(&held));

    let argv = fake.read("node-attach-argv").expect("agent attach argv");
    let args: Vec<&str> = argv.lines().collect();
    assert_eq!(
        &args[..5],
        ["--json", "agent", "orchestrator", "attach", "global"]
    );
    assert_eq!(args[5], "--surface");
    assert_eq!(args[6].len(), 26, "the app names a ULID surface: {args:?}");
    assert!(!args.contains(&"--holder"), "no home holder flag: {args:?}");
    assert!(
        !args.contains(&"--takeover"),
        "an unconfirmed takeover is not forced"
    );
    assert_eq!(fake.attach_count(), 1);
    assert!(
        wait_until(|| fake.stdin_open(), Duration::from_secs(2)).await,
        "the agent child holds the lease on stdin"
    );

    let released = writer.release().await;
    assert_eq!(released.state, ChatWriterState::Available);
    assert!(
        wait_until(|| fake.released(), Duration::from_secs(2)).await,
        "closing stdin releases the agent lease"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn colocated_conflict_needs_a_confirmed_takeover_and_failures_stay_honest() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated-conflict");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    assert_eq!(writer.probe().await.state, ChatWriterState::Available);
    let error = writer.take_over(false).await.unwrap_err();
    assert_eq!(error, ChatWriterError::AttachConflict);
    assert_eq!(writer.view().state, ChatWriterState::Available);
    let held = writer.take_over(true).await.expect("confirmed takeover");
    assert_eq!(held.state, ChatWriterState::Held);
    let argv = fake.read("node-attach-argv").expect("agent attach argv");
    assert!(argv.lines().any(|arg| arg == "--takeover"));
    writer.release().await;

    // A refusal (for example a stopped orchestrator) maps to attach_refused, not success.
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated-stopped");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    writer.probe().await;
    let error = writer.take_over(false).await.unwrap_err();
    assert_eq!(error, ChatWriterError::AttachRefused);
    let view = writer.view();
    assert_eq!(view.state, ChatWriterState::Unavailable);
    assert_eq!(view.reason, Some(ChatWriterReason::AttachRefused));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_orchestrator_changes_its_model_on_the_v2_endpoint_and_without_it_is_gated() {
    let fake = FakeStackspirit::new();
    let engine = FakeEngine::new(Some(expected_auth()));
    engine.set_v2_log("openrouter", "google/gemini-4-neon");
    fake.set_url(&format!("http://127.0.0.1:{}", engine.port()));
    let workspace = tempfile::tempdir().unwrap();
    let provider = provider_with_writer(&fake, Arc::new(PanicEngine), workspace.path());

    let view = provider.start(&global_input()).await.unwrap();
    assert_eq!(view.access, ChatAccess::ReadOnly);
    let seat = view.model.expect("the seat reads the session's model");
    assert!(seat.id.ends_with("google/gemini-4-neon"), "{}", seat.id);
    // Without the lease the change is refused and nothing reaches the host.
    let error = provider
        .set_model(&ChatSessionId::Global, "deepseek/deepseek-flash")
        .await
        .expect_err("no lease, no model change");
    assert!(error.message.contains("chat_model_gated"), "{error}");
    assert!(
        !engine
            .requests()
            .iter()
            .any(|request| request.path.ends_with("/model")),
        "a gated change must not call the host"
    );

    provider
        .take_over(&ChatSessionId::Global, false)
        .await
        .expect("the fake attach grants");
    let changed = provider
        .set_model(&ChatSessionId::Global, "deepseek/deepseek-flash")
        .await
        .expect("the lease holder may change the model");
    let seat = changed.model.expect("the seat follows the change");
    assert_eq!(seat.provider, "deepseek");
    assert!(seat.id.ends_with("deepseek-flash"), "{}", seat.id);

    let sent = engine
        .requests()
        .into_iter()
        .find(|request| request.method == "POST" && request.path.ends_with("/model"))
        .expect("the v2 model endpoint must be called");
    assert_eq!(sent.path, format!("/api/session/{NATIVE}/model"));
    let body: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(body["model"]["id"], "deepseek-flash");
    assert_eq!(body["model"]["providerID"], "deepseek");

    // History reflects the change as a `model-switched` item.
    let page = provider
        .log(
            &ChatSessionId::Global,
            &spirit_core::engine::chat::ChatLogQuery {
                cursor: None,
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    let switched = page
        .messages
        .iter()
        .find_map(|message| message.model_switch.clone())
        .expect("a model-switched item is recorded");
    assert_eq!(switched.provider, "deepseek");
    assert_eq!(switched.id, "deepseek-flash");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_takeover_the_home_rejects_is_unpublished_and_stays_read_only() {
    // Case 1: the agent says the publish fell back to node-local.
    // Case 2: an older agent prints no marker, but the home still shows another owner.
    for (publish, home_owner) in [
        ("no_agent", "foreign"),
        ("", "foreign"),
        ("not_held", "desktop"),
    ] {
        let fake = FakeStackspirit::new();
        fake.set_mode("attach-colocated");
        fake.write("home-owner", home_owner);
        if !publish.is_empty() {
            fake.write("publish", publish);
        }
        let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
        writer.probe().await;
        let error = writer.take_over(true).await.unwrap_err();
        assert_eq!(error, ChatWriterError::TakeoverUnpublished);
        assert!(
            error
                .spirit()
                .message
                .starts_with("chat_takeover_unpublished"),
            "{}",
            error.spirit().message
        );
        let view = writer.view();
        assert_ne!(view.state, ChatWriterState::Held, "never claim to write");
        assert!(!view.can_release);
        assert!(
            wait_until(|| fake.left(), Duration::from_secs(2)).await,
            "the unaccepted attach child ends"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_takeover_the_home_accepts_is_desktop_and_writable_and_leaves_a_trace() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    writer.probe().await;
    let log = std::env::temp_dir().join("stackspirit-chat-diag.log");
    let before = std::fs::read_to_string(&log).unwrap_or_default().len();
    spirit_core::engine::chat::diag::force_enabled(true);
    let held = writer.take_over(true).await.expect("accepted takeover");
    spirit_core::engine::chat::diag::force_enabled(false);
    assert_eq!(held.state, ChatWriterState::Held);
    assert!(held.can_release, "the view is writable");

    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let added = &text[before.min(text.len())..];
    let surface = fake.surface_ids().remove(0);
    assert!(added.contains("takeover_spawn program="), "{added}");
    assert!(
        added.contains("agent orchestrator attach global --surface"),
        "{added}"
    );
    assert!(added.contains("--takeover"), "{added}");
    assert!(
        !added.contains(&surface),
        "the surface is redacted to a prefix: {added}"
    );
    assert!(
        added.contains("takeover_grant")
            && added.contains("kind=desktop")
            && added.contains("label=StackSpirit Desktop · fake-node")
            && added.contains("epoch=1"),
        "{added}"
    );
    assert!(added.contains("accepted=true"), "{added}");
    writer.release().await;
}

// ---------------------------------------------------------------------------------------
// SS-270: one stable surface id per app install.
// ---------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_takeovers_from_the_same_app_use_the_same_surface_id() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    writer.probe().await;
    writer.take_over(true).await.expect("first takeover");
    writer.release().await;
    writer.take_over(true).await.expect("second takeover");
    let ids = fake.surface_ids();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_eq!(ids[0], ids[1], "a re-takeover reuses the install's surface");
    assert_eq!(ids[0], fake.config().surface().id());
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_owner_that_is_this_install_is_adopted_as_owner_without_takeover() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    fake.write("home-owner", "desktop-surface");
    fake.write("home-owner-surface", &fake.config().surface().id());
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    let view = writer.probe().await;
    assert_eq!(view.state, ChatWriterState::Held, "own lease is adopted");
    assert!(view.can_release, "writable seat");
    assert!(
        fake.attach_calls()
            .iter()
            .all(|call| !call.iter().any(|arg| arg == "--takeover")),
        "adoption never asks for a takeover"
    );
    let _ = writer.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_different_desktop_surface_stays_read_only_and_is_named_other_window() {
    let fake = FakeStackspirit::new();
    fake.set_mode("attach-colocated");
    fake.write("home-owner", "desktop-surface");
    fake.write("home-owner-surface", "01ARZ3NDEKTSV4RRFFQ69G5FBZ");
    let writer = colocated_writer(&fake, Some(ConnectedAgentNode::local("fake-node")));
    let view = writer.probe().await;
    assert_eq!(
        view.state,
        ChatWriterState::Available,
        "Take over is offered"
    );
    assert_eq!(fake.attach_count(), 0, "no attach for a foreign surface");
    let owner = writer.observed_ownership().expect("owner named");
    assert_eq!(
        owner.label.as_deref(),
        Some("StackSpirit Desktop · fake-node (other window)")
    );
}

#[test]
fn the_persisted_surface_file_is_private_stable_and_holds_no_secret() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let first = spirit_core::engine::chat::SurfaceIdentity::in_dir(dir.path()).id();
    let second = spirit_core::engine::chat::SurfaceIdentity::in_dir(dir.path()).id();
    assert_eq!(first, second, "a restart reuses the persisted id");
    let path = dir.path().join("surface.json");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(value, json!({ "surface_id": first }));
}

// ---- ss-271: reclaim the session on launch --------------------------------------------

fn relaunched_writer(fake: &FakeStackspirit) -> Arc<ChatWriter> {
    // A new process: a fresh manager over the same private identity directory.
    writer_for(fake)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_takeover_quit_relaunch_is_writable_on_the_same_surface_without_a_click() {
    let fake = FakeStackspirit::new();
    let first = writer_for(&fake);
    first.probe().await;
    first.take_over(false).await.unwrap();
    let own = first.config_surface_id();
    // Quitting leaves the lease recorded (stale); it is never a release.
    first.leave_on_exit().await;
    assert!(
        wait_until(|| fake.left(), Duration::from_secs(2)).await,
        "the attach child ends on quit"
    );
    assert!(
        !fake.released(),
        "quitting never runs `orchestrator release`"
    );
    drop(first);

    let second = relaunched_writer(&fake);
    let before = second.view();
    assert_eq!(
        before.state,
        ChatWriterState::Attaching,
        "no read-only flash"
    );
    assert_eq!(before.reason, Some(ChatWriterReason::Restoring));
    assert!(!before.can_take_over);
    let view = second.probe().await;
    assert_eq!(
        view.state,
        ChatWriterState::Held,
        "reclaimed without a click"
    );
    assert!(view.can_release);
    assert_eq!(
        second.config_surface_id(),
        own,
        "the persisted surface id is reused"
    );
    assert_eq!(fake.attach_count(), 2);
    let calls = fake.attach_calls();
    assert!(
        calls
            .last()
            .is_some_and(|call| call.iter().any(|arg| arg == "--takeover")),
        "a reclaim attaches with takeover: {calls:?}"
    );
    let _ = second.release().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_explicit_release_then_relaunch_does_not_reclaim() {
    let fake = FakeStackspirit::new();
    let first = writer_for(&fake);
    first.probe().await;
    first.take_over(false).await.unwrap();
    first.release().await;
    drop(first);

    let second = relaunched_writer(&fake);
    assert_ne!(
        second.view().reason,
        Some(ChatWriterReason::Restoring),
        "an explicit release leaves nothing to restore"
    );
    let view = second.probe().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(view.can_take_over);
    assert_eq!(fake.attach_count(), 1, "no second attach");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_stays_read_only_when_another_live_surface_owns_the_session() {
    let fake = FakeStackspirit::new();
    let first = writer_for(&fake);
    first.probe().await;
    first.take_over(false).await.unwrap();
    first.leave_on_exit().await;
    drop(first);

    fake.set_mode("endpoint-other");
    let second = relaunched_writer(&fake);
    let view = second.probe().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(view.can_take_over, "read-only plus Take over as before");
    assert_eq!(view.reason, None);
    assert_eq!(
        fake.attach_count(),
        1,
        "another owner is never taken over silently"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_identity_file_is_private_and_holds_no_token() {
    use std::os::unix::fs::PermissionsExt;
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();
    let path = fake.dir.path().join("app").join("surface.json");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let text = std::fs::read_to_string(&path).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["last_held", "surface_id"]);
    assert!(!text.contains(&fake.canary));
    assert!(!text.to_lowercase().contains("token"));
    writer.release().await;
    let cleared: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        cleared.get("last_held").is_none(),
        "explicit release clears the marker"
    );
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

// ---- ss-272: activity is stored, closing never releases --------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn activity_lines_reach_the_attach_child_and_only_explicit_release_runs_the_release_command()
{
    use spirit_core::engine::chat::ChatActivity;
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.take_over(false).await.unwrap();

    writer.set_activity(ChatActivity::Working);
    writer.set_activity(ChatActivity::Waiting);
    writer.set_activity(ChatActivity::Idle);
    assert!(
        wait_until(|| fake.activity_lines().len() == 3, Duration::from_secs(2)).await,
        "every change is queued to the child: {:?}",
        fake.activity_lines()
    );
    assert_eq!(
        fake.activity_lines(),
        ["activity working", "activity waiting", "activity idle"]
    );
    assert!(!fake.released(), "activity never releases");

    let view = writer.release().await;
    assert_eq!(view.state, ChatWriterState::Available);
    assert!(wait_until(|| fake.left(), Duration::from_secs(2)).await);
    assert!(
        wait_until(|| fake.released(), Duration::from_secs(2)).await,
        "an explicit Release runs `orchestrator release`"
    );
    let argv = fake.read("release-argv").expect("release argv recorded");
    assert!(argv.lines().any(|arg| arg == "orchestrator"));
    assert!(argv.lines().any(|arg| arg == "release"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_writer_that_attaches_mid_turn_replays_the_current_activity() {
    use spirit_core::engine::chat::ChatActivity;
    let fake = FakeStackspirit::new();
    let writer = writer_for(&fake);
    writer.probe().await;
    writer.set_activity(ChatActivity::Working);
    writer.take_over(false).await.unwrap();
    assert!(
        wait_until(
            || fake.activity_lines() == ["activity working"],
            Duration::from_secs(2)
        )
        .await,
        "{:?}",
        fake.activity_lines()
    );
    writer.leave_on_exit().await;
    assert!(!fake.released());
}
