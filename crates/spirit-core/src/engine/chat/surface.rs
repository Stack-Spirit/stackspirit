//! The one stable surface identity of this app install.
//!
//! A surface id names *this app* to the StackSpirit home and the node agent. It is generated once,
//! stored in a private file (`surface.json`, mode 0600) and reused for every attach,
//! takeover and restart, so the app recognises its own lease and the home never accumulates
//! one surface per takeover. The file never holds a token:
//! `{ "surface_id": "<ULID>", "last_held": "<rfc3339>" }`. `last_held` is present while this
//! install last held the session and did not explicitly release it; a relaunch reclaims the
//! session only then.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use super::endpoint::valid_surface_id;
use super::model::ChatOwnershipView;

const FILE_NAME: &str = "surface.json";
const OTHER_WINDOW: &str = " (other window)";

#[derive(Serialize, Deserialize)]
struct SurfaceFile {
    surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_held: Option<String>,
}

/// A lazily loaded, process-shared surface id backed by an optional private file.
#[derive(Clone)]
pub struct SurfaceIdentity {
    inner: Arc<Inner>,
}

struct Inner {
    path: Option<PathBuf>,
    seed: Option<String>,
    cached: Mutex<Option<Loaded>>,
}

#[derive(Clone)]
struct Loaded {
    id: String,
    last_held: Option<String>,
}

impl fmt::Debug for SurfaceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SurfaceIdentity")
            .field("surface_id", &"[redacted]")
            .finish()
    }
}

impl Default for SurfaceIdentity {
    /// The production default: `~/.stackspirit/surface.json`, or memory only when no
    /// home directory resolves. On first launch, if `~/.stackspirit-agent/orchestrators/global`
    /// already holds a paired surface id, adopt it so Desktop UI and the co-located
    /// orchestrator's embedded MCP share one surface id and never fight over the lease.
    fn default() -> Self {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()));
        let path = home
            .as_ref()
            .map(|home| PathBuf::from(home).join(".stackspirit").join(FILE_NAME));
        let seed = home.as_ref().and_then(|home| {
            read_paired_global_surface(&PathBuf::from(home).join(".stackspirit-agent"))
        });
        Self::with_seed(path, seed)
    }
}

impl SurfaceIdentity {
    /// Backs the identity with `path`, or memory only for `None`.
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        Self::with_seed(path, None)
    }

    fn with_seed(path: Option<PathBuf>, seed: Option<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                path,
                seed,
                cached: Mutex::new(None),
            }),
        }
    }

    /// Backs the identity with `dir/surface.json`.
    #[must_use]
    pub fn in_dir(dir: &Path) -> Self {
        Self::new(Some(dir.join(FILE_NAME)))
    }

    /// The surface id, generated and persisted on first use.
    #[must_use]
    pub fn id(&self) -> String {
        self.with_loaded(|loaded| loaded.id.clone())
    }

    /// True when this install last held the session and has not explicitly released it.
    #[must_use]
    pub fn was_held(&self) -> bool {
        self.with_loaded(|loaded| loaded.last_held.is_some())
    }

    /// Records that this install holds the session now (a takeover succeeded).
    pub fn mark_held(&self) {
        self.set_last_held(Some(
            time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
        ));
    }

    /// Forgets the held marker: the user explicitly released, so a relaunch must not reclaim.
    pub fn clear_held(&self) {
        self.set_last_held(None);
    }

    fn set_last_held(&self, value: Option<String>) {
        let mut cached = self.lock();
        let loaded = self.load(&mut cached);
        if loaded.last_held == value {
            return;
        }
        loaded.last_held = value;
        if let Some(path) = self.inner.path.as_deref() {
            // A failed write keeps the in-memory marker; a later change retries.
            let _ = write_file(path, &loaded.clone());
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Loaded>> {
        self.inner
            .cached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn with_loaded<T>(&self, read: impl FnOnce(&Loaded) -> T) -> T {
        let mut cached = self.lock();
        read(self.load(&mut cached))
    }

    fn load<'a>(&self, cached: &'a mut Option<Loaded>) -> &'a mut Loaded {
        cached.get_or_insert_with(|| {
            self.inner
                .path
                .as_deref()
                .and_then(read_file)
                .unwrap_or_else(|| {
                    let loaded = Loaded {
                        id: self
                            .inner
                            .seed
                            .clone()
                            .filter(|id| valid_surface_id(id))
                            .unwrap_or_else(|| ulid::Ulid::generate().to_string()),
                        last_held: None,
                    };
                    if let Some(path) = self.inner.path.as_deref() {
                        // A failed write keeps the in-memory id; the next start generates anew.
                        let _ = write_file(path, &loaded);
                    }
                    loaded
                })
        })
    }

    /// Names a desktop owner that is not this app distinguishably, never as "me".
    pub(crate) fn mark_other_window(
        &self,
        owner_surface: Option<&str>,
        view: &mut ChatOwnershipView,
    ) {
        if !view.kind.eq_ignore_ascii_case("desktop") || owner_surface == Some(self.id().as_str()) {
            return;
        }
        let label = view
            .label
            .take()
            .unwrap_or_else(|| "StackSpirit Desktop".to_owned());
        view.label = Some(if label.ends_with(OTHER_WINDOW) {
            label
        } else {
            format!("{label}{OTHER_WINDOW}")
        });
    }
}

fn read_paired_global_surface(agent_home: &Path) -> Option<String> {
    let path = agent_home
        .join("orchestrators")
        .join("global")
        .join("orchestrator.json");
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let surface = value.get("surface")?.as_str()?;
    valid_surface_id(surface).then(|| surface.to_owned())
}

fn read_file(path: &Path) -> Option<Loaded> {
    let text = std::fs::read_to_string(path).ok()?;
    let file: SurfaceFile = serde_json::from_str(&text).ok()?;
    valid_surface_id(&file.surface_id).then_some(Loaded {
        id: file.surface_id,
        last_held: file.last_held,
    })
}

fn write_file(path: &Path, loaded: &Loaded) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string(&SurfaceFile {
        surface_id: loaded.id.clone(),
        last_held: loaded.last_held.clone(),
    })
    .map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(body.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}
