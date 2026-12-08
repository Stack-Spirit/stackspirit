//! Settings cache: CLI catalog, cache round-trip, pinned OpenCode and disconnect.
use std::sync::Arc;

use spirit_core::SpiritError;
use spirit_core::clis::{CliScanReport, SCANNED_CLI_IDS, UnifiedCliReport};
use spirit_core::harnesses::HarnessTargetKind;
use spirit_core::settings_cache::{
    ConnectionScope, HarnessConnection, SettingsCacheStore, disconnect_harness, load_cached_clis,
    load_cached_harnesses, mark_harness_connected, rescan_clis,
};
use spirit_core::ssh::CommandRunner;
use spirit_core::ssh::command::{CommandOutput, CommandSpec};

struct Scripted;

#[async_trait::async_trait]
impl CommandRunner for Scripted {
    async fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, SpiritError> {
        let binary = spec.args.get(3).cloned().unwrap_or_default();
        if binary == "git" {
            Ok(CommandOutput::ok("git version 2.43.0\n"))
        } else {
            Ok(CommandOutput::fail(127, "not found"))
        }
    }
}

fn store() -> (tempfile::TempDir, SettingsCacheStore) {
    let dir = tempfile::tempdir().unwrap();
    let store =
        SettingsCacheStore::new(dir.path().join(".stackspirit").join("settings-cache.json"));
    (dir, store)
}

#[test]
fn catalog_has_dev_and_harness_clis() {
    for id in [
        "gh",
        "git",
        "docker",
        "supabase",
        "stripe",
        "vercel",
        "aws",
        "gcloud",
        "fly",
        "kubectl",
        "railway",
        "az",
        "terraform",
        "pnpm",
        "uv",
        "node",
        "cargo",
        "bun",
        "python3",
        "claude",
        "codex",
        "cursor",
        "agy",
        "opencode",
        "gemini",
        "grok",
        "stackspirit",
    ] {
        assert!(SCANNED_CLI_IDS.contains(&id), "{id} missing");
    }
}

#[tokio::test]
async fn cache_round_trips_clis_without_probing() {
    let (_dir, store) = store();
    assert!(load_cached_clis(&store).is_none());
    let fresh = rescan_clis(&store, None, Arc::new(Scripted)).await.unwrap();
    let cached = load_cached_clis(&store).unwrap();
    assert_eq!(cached, fresh);
    let git = cached.clis.iter().find(|c| c.id == "git").unwrap();
    assert_eq!(
        git.local.as_ref().unwrap().version.as_deref(),
        Some("2.43.0")
    );
    assert!(git.remote.is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(_dir.path().join(".stackspirit").join("settings-cache.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn corrupt_cache_reads_empty() {
    let (dir, store) = store();
    let path = dir.path().join(".stackspirit");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("settings-cache.json"), b"{not json").unwrap();
    assert!(load_cached_clis(&store).is_none());
}

#[test]
fn opencode_is_pinned_connected_and_cannot_be_disconnected() {
    let (_dir, store) = store();
    let entries = load_cached_harnesses(&store, true);
    let opencode = entries.iter().find(|e| e.id == "opencode").unwrap();
    assert_eq!(opencode.connection, HarnessConnection::Both);
    assert!(opencode.pinned);
    assert!(disconnect_harness(&store, "opencode", ConnectionScope::Both, true).is_err());
    // Without the bundled engine it is an ordinary harness.
    assert!(load_cached_harnesses(&store, false).is_empty());
    assert!(disconnect_harness(&store, "opencode", ConnectionScope::Local, false).is_ok());
}

#[test]
fn disconnect_harness_updates_persisted_state_by_scope() {
    let (_dir, store) = store();
    mark_harness_connected(&store, "codex", ConnectionScope::Both, true).unwrap();
    let state = |entries: Vec<spirit_core::settings_cache::HarnessConnectionEntry>| {
        entries
            .into_iter()
            .find(|e| e.id == "codex")
            .unwrap()
            .connection
    };
    assert_eq!(
        state(load_cached_harnesses(&store, true)),
        HarnessConnection::Both
    );
    let after = disconnect_harness(&store, "codex", ConnectionScope::Local, true).unwrap();
    assert_eq!(state(after), HarnessConnection::Remote);
    assert_eq!(
        state(load_cached_harnesses(&store, true)),
        HarnessConnection::Remote
    );
    disconnect_harness(&store, "codex", ConnectionScope::Remote, true).unwrap();
    assert_eq!(
        state(load_cached_harnesses(&store, true)),
        HarnessConnection::Disconnected
    );
    mark_harness_connected(&store, "codex", ConnectionScope::Both, true).unwrap();
    assert_eq!(
        state(load_cached_harnesses(&store, true)),
        HarnessConnection::Both
    );
    disconnect_harness(&store, "codex", ConnectionScope::Both, true).unwrap();
    assert_eq!(
        state(load_cached_harnesses(&store, true)),
        HarnessConnection::Disconnected
    );
    assert!(disconnect_harness(&store, "../evil", ConnectionScope::Both, true).is_err());
}

#[test]
fn unified_report_pairs_both_machines() {
    let report = CliScanReport {
        target: HarnessTargetKind::Local,
        clis: vec![],
        timed_out: true,
    };
    let unified = UnifiedCliReport::from_reports(Some(&report), None);
    assert_eq!(unified.clis.len(), SCANNED_CLI_IDS.len());
    assert!(unified.timed_out);
}
