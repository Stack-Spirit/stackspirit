//! Persisted Settings state: the last CLI scan (This Mac + Home / VPS) and each harness's
//! connection state, stored in `~/.stackspirit/settings-cache.json`.
//!
//! Settings reads the cache first so it opens instantly, then calls the explicit
//! `rescan_*` functions, which probe, persist and return fresh data. The file holds only
//! ids, versions, booleans and typed statuses: never a path, token, account or raw output.
//! Writes are atomic and owner-only (`0o600`, directory `0o700`). A missing or corrupt file
//! reads as an empty cache.
//!
//! Bundled OpenCode is pinned: while the bundled engine is active it is `both` and cannot
//! be disconnected.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clis::{UnifiedCliReport, scan_clis_unified};
use crate::error::{SpiritError, SpiritErrorCode};
use crate::harnesses::{
    BundledEngineSnapshot, HarnessManifest, HarnessProbeTarget, probe_harness_with_bundled,
};
use crate::ssh::CommandRunner;

/// The harness id that is always connected while the bundled engine is active.
pub const BUNDLED_HARNESS_ID: &str = "opencode";

const CACHE_VERSION: u32 = 1;

/// Where a harness is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessConnection {
    /// Connected on This Mac only.
    Local,
    /// Connected on Home / VPS only.
    Remote,
    /// Connected on both.
    Both,
    /// Connected nowhere.
    Disconnected,
}

impl HarnessConnection {
    const fn from_sides(local: bool, remote: bool) -> Self {
        match (local, remote) {
            (true, true) => Self::Both,
            (true, false) => Self::Local,
            (false, true) => Self::Remote,
            (false, false) => Self::Disconnected,
        }
    }
}

/// Which side(s) a connect/disconnect applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionScope {
    /// This Mac and Home / VPS.
    Both,
    /// This Mac.
    Local,
    /// Home / VPS.
    Remote,
}

impl ConnectionScope {
    const fn local(self) -> bool {
        matches!(self, Self::Both | Self::Local)
    }
    const fn remote(self) -> bool {
        matches!(self, Self::Both | Self::Remote)
    }
}

/// Persisted state of one harness.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectionState {
    /// Manifest id.
    pub id: String,
    /// Last probe proved it ready on This Mac.
    #[serde(default)]
    pub local: bool,
    /// Last probe proved it ready on Home / VPS.
    #[serde(default)]
    pub remote: bool,
    /// The owner detached it on This Mac; a rescan keeps it detached until reconnected.
    #[serde(default)]
    pub detached_local: bool,
    /// The owner detached it on Home / VPS.
    #[serde(default)]
    pub detached_remote: bool,
}

/// One harness as returned to Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConnectionEntry {
    /// Manifest id.
    pub id: String,
    /// Connection state.
    pub connection: HarnessConnection,
    /// True when the connection is pinned (bundled OpenCode) and cannot be disconnected.
    pub pinned: bool,
}

/// The file contents.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsCache {
    /// Schema version.
    #[serde(default)]
    pub version: u32,
    /// Unix seconds of the last CLI scan.
    #[serde(default)]
    pub clis_scanned_at: Option<u64>,
    /// Last CLI scan.
    #[serde(default)]
    pub clis: Option<UnifiedCliReport>,
    /// Unix seconds of the last harness probe.
    #[serde(default)]
    pub harnesses_scanned_at: Option<u64>,
    /// Per-harness state.
    #[serde(default)]
    pub harnesses: Vec<HarnessConnectionState>,
}

/// The settings cache file.
#[derive(Debug, Clone)]
pub struct SettingsCacheStore {
    path: PathBuf,
}

impl SettingsCacheStore {
    /// A store at an explicit file path (tests, headless callers).
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The store at `~/.stackspirit/settings-cache.json`.
    pub fn for_home() -> Result<Self, SpiritError> {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
            .ok_or_else(|| {
                SpiritError::new(
                    SpiritErrorCode::Io,
                    "could not resolve the home directory for the settings cache",
                )
            })?;
        Ok(Self::new(
            PathBuf::from(home)
                .join(".stackspirit")
                .join("settings-cache.json"),
        ))
    }

    /// Reads the cache; a missing, unreadable or corrupt file is an empty cache.
    #[must_use]
    pub fn load(&self) -> SettingsCache {
        fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Atomically writes the cache, owner-only.
    pub fn save(&self, cache: &SettingsCache) -> Result<(), SpiritError> {
        let mut cache = cache.clone();
        cache.version = CACHE_VERSION;
        let bytes = serde_json::to_vec_pretty(&cache).map_err(|error| {
            SpiritError::new(
                SpiritErrorCode::Internal,
                format!("encoding cache: {error}"),
            )
        })?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|error| {
                SpiritError::io("creating the settings cache directory", &error)
            })?;
            restrict_directory(dir);
        }
        let temporary = self.path.with_extension("json.tmp");
        write_atomic(&temporary, &self.path, &bytes)
    }
}

fn write_atomic(temporary: &Path, destination: &Path, bytes: &[u8]) -> Result<(), SpiritError> {
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut handle = options
            .open(temporary)
            .map_err(|error| SpiritError::io("creating the settings cache", &error))?;
        handle
            .write_all(bytes)
            .map_err(|error| SpiritError::io("writing the settings cache", &error))?;
        handle
            .sync_all()
            .map_err(|error| SpiritError::io("syncing the settings cache", &error))?;
    }
    fs::rename(temporary, destination)
        .map_err(|error| SpiritError::io("replacing the settings cache", &error))
}

#[cfg(unix)]
fn restrict_directory(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_directory(_path: &Path) {}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn entries(cache: &SettingsCache, bundled_active: bool) -> Vec<HarnessConnectionEntry> {
    let mut out: Vec<HarnessConnectionEntry> = cache
        .harnesses
        .iter()
        .map(|state| {
            let pinned = bundled_active && state.id == BUNDLED_HARNESS_ID;
            HarnessConnectionEntry {
                id: state.id.clone(),
                connection: if pinned {
                    HarnessConnection::Both
                } else {
                    HarnessConnection::from_sides(state.local, state.remote)
                },
                pinned,
            }
        })
        .collect();
    if bundled_active && !out.iter().any(|e| e.id == BUNDLED_HARNESS_ID) {
        out.push(HarnessConnectionEntry {
            id: BUNDLED_HARNESS_ID.to_owned(),
            connection: HarnessConnection::Both,
            pinned: true,
        });
    }
    out
}

/// Cached CLI scan; instant, never probes.
#[must_use]
pub fn load_cached_clis(store: &SettingsCacheStore) -> Option<UnifiedCliReport> {
    store.load().clis
}

/// Cached harness connection states; instant, never probes.
#[must_use]
pub fn load_cached_harnesses(
    store: &SettingsCacheStore,
    bundled_active: bool,
) -> Vec<HarnessConnectionEntry> {
    entries(&store.load(), bundled_active)
}

/// Scans This Mac (and Home / VPS when given), persists and returns the report.
pub async fn rescan_clis(
    store: &SettingsCacheStore,
    remote: Option<&HarnessProbeTarget>,
    runner: Arc<dyn CommandRunner>,
) -> Result<UnifiedCliReport, SpiritError> {
    let report = scan_clis_unified(remote, runner).await;
    let mut cache = store.load();
    cache.clis = Some(report.clone());
    cache.clis_scanned_at = Some(now_secs());
    store.save(&cache)?;
    Ok(report)
}

/// Probes every manifest on This Mac (and Home / VPS when given), persists and returns the
/// connection states. Sides the owner detached stay detached.
pub async fn rescan_harnesses(
    store: &SettingsCacheStore,
    manifests: &[HarnessManifest],
    remote: Option<&HarnessProbeTarget>,
    runner: Arc<dyn CommandRunner>,
    bundled: Option<&BundledEngineSnapshot>,
) -> Result<Vec<HarnessConnectionEntry>, SpiritError> {
    let mut cache = store.load();
    let local_target = HarnessProbeTarget::Local;
    let mut states = Vec::with_capacity(manifests.len());
    for manifest in manifests {
        let previous = cache
            .harnesses
            .iter()
            .find(|s| s.id == manifest.id)
            .cloned()
            .unwrap_or_default();
        let local_ready =
            probe_harness_with_bundled(manifest, &local_target, runner.clone(), bundled)
                .await
                .ready();
        let remote_ready = match remote {
            Some(target) => probe_harness_with_bundled(manifest, target, runner.clone(), bundled)
                .await
                .ready(),
            // Home unreachable or not connected: keep what we last knew.
            None => previous.remote,
        };
        states.push(HarnessConnectionState {
            id: manifest.id.clone(),
            local: local_ready && !previous.detached_local,
            remote: remote_ready && !previous.detached_remote,
            detached_local: previous.detached_local,
            detached_remote: previous.detached_remote,
        });
    }
    cache.harnesses = states;
    cache.harnesses_scanned_at = Some(now_secs());
    store.save(&cache)?;
    Ok(entries(&cache, bundled.is_some_and(|b| b.healthy)))
}

/// Clears a detach after the owner reconnects (call once a login succeeded).
pub fn mark_harness_connected(
    store: &SettingsCacheStore,
    id: &str,
    scope: ConnectionScope,
    bundled_active: bool,
) -> Result<Vec<HarnessConnectionEntry>, SpiritError> {
    update_state(store, id, |state| {
        if scope.local() {
            state.detached_local = false;
            state.local = true;
        }
        if scope.remote() {
            state.detached_remote = false;
            state.remote = true;
        }
    })
    .map(|cache| entries(&cache, bundled_active))
}

/// Detaches a harness on `Both`, `Local` or `Remote` and persists it. Bundled OpenCode is
/// pinned while the bundled engine is active and is refused.
pub fn disconnect_harness(
    store: &SettingsCacheStore,
    id: &str,
    scope: ConnectionScope,
    bundled_active: bool,
) -> Result<Vec<HarnessConnectionEntry>, SpiritError> {
    if bundled_active && id == BUNDLED_HARNESS_ID {
        return Err(SpiritError::new(
            SpiritErrorCode::Refused,
            "OpenCode is the bundled StackSpirit engine and is always connected",
        ));
    }
    update_state(store, id, |state| {
        if scope.local() {
            state.local = false;
            state.detached_local = true;
        }
        if scope.remote() {
            state.remote = false;
            state.detached_remote = true;
        }
    })
    .map(|cache| entries(&cache, bundled_active))
}

fn update_state(
    store: &SettingsCacheStore,
    id: &str,
    apply: impl FnOnce(&mut HarnessConnectionState),
) -> Result<SettingsCache, SpiritError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(SpiritError::invalid_input("id", "not a harness id"));
    }
    let mut cache = store.load();
    let index = if let Some(index) = cache.harnesses.iter().position(|s| s.id == id) {
        index
    } else {
        cache.harnesses.push(HarnessConnectionState {
            id: id.to_owned(),
            ..HarnessConnectionState::default()
        });
        cache.harnesses.len() - 1
    };
    apply(&mut cache.harnesses[index]);
    store.save(&cache)?;
    Ok(cache)
}
