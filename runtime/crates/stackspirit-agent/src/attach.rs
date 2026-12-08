//! Node-local session lease for a co-located desktop attach.
//!
//! `stackspirit agent orchestrator attach` lets a desktop app on the same machine as an
//! agent-hosted orchestrator take the session over and write to the app's loopback engine
//! directly. The home database is out of reach of the agent, so this lease is a private,
//! node-local cooperative record: `orchestrators/<name>/attach-lease.json` (0600). It never
//! holds or prints a token, and it never replaces the home's own ownership record.
//!
//! The holder refreshes `heartbeat_at` every [`ATTACH_HEARTBEAT`]. A lease whose heartbeat is
//! [`ATTACH_STALE_AFTER`] old, or whose holder process is gone, is stale and replaceable. A
//! live lease held by another surface refuses with `lease_conflict` unless the caller passes
//! `takeover`, which replaces the record after a short bounded drain. Takeover is
//! cooperative: the previous holder notices on its next check and exits.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stackspirit_protocol::{
    EndpointAccess, NodeName, OrchestratorEndpoint, OrchestratorError, OrchestratorNodeState, OwnerStatus,
    OwnershipMode, OwnershipState, SessionId, SessionOwner, SurfaceActivity, SurfaceId, SurfaceKind, Timestamp,
};

use crate::client::validate_surface_id;
use crate::orchestrator::{OrchestratorHost, process_alive, write_atomic_private};
use crate::socket::{SocketRequest, SocketResponse, owner_over_socket};

/// How often a holder refreshes its lease while stdin stays open.
pub const ATTACH_HEARTBEAT: Duration = Duration::from_secs(5);
/// A lease whose heartbeat is this old is stale and replaceable.
pub const ATTACH_STALE_AFTER: Duration = Duration::from_secs(60);
/// The bounded wait for a replaced holder to exit during a takeover.
pub const ATTACH_DRAIN: Duration = Duration::from_secs(2);
/// How often a holder re-reads the lease file to notice a replacement.
pub const ATTACH_WATCH_TICK: Duration = Duration::from_millis(200);
/// File name of the lease record inside the orchestrator directory.
pub const ATTACH_LEASE_FILE: &str = "attach-lease.json";
/// Holder name recorded when the caller does not name one.
pub const DEFAULT_HOLDER: &str = "stackspirit";
/// How long a publish waits for the home's verdict through the running agent.
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a heartbeat or release waits for the home's verdict.
const OWNER_TICK_TIMEOUT: Duration = Duration::from_secs(5);

/// The private lease record. It carries no token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachLeaseRecord {
    /// Surface that holds the lease.
    pub surface: SurfaceId,
    /// Surface kind recorded for the owner view.
    pub kind: SurfaceKind,
    /// Optional friendly label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Holder name.
    pub holder: String,
    /// Process id of the holder.
    pub pid: u32,
    /// Bumped on every acquire or takeover.
    pub epoch: u64,
    /// When the lease was acquired.
    pub acquired_at: Timestamp,
    /// Last heartbeat.
    pub heartbeat_at: Timestamp,
}

impl AttachLeaseRecord {
    /// Returns whether the lease is still live at `now`.
    ///
    /// A foreign holder whose process is gone is dead at once; the holder's own process is
    /// judged by the heartbeat alone.
    fn is_live_at(&self, now: Timestamp) -> bool {
        if now.since(self.heartbeat_at) >= ATTACH_STALE_AFTER {
            return false;
        }
        self.pid == std::process::id() || process_alive(self.pid)
    }
}

/// What the caller asks of an attach.
#[derive(Debug, Clone)]
pub struct AttachOptions {
    /// The surface that wants to write; supplied by the caller.
    pub surface: SurfaceId,
    /// Optional friendly label.
    pub label: Option<String>,
    /// Replace a live lease held by another surface.
    pub takeover: bool,
    /// Holder name.
    pub holder: String,
    /// The bounded takeover drain.
    pub drain: Duration,
}

impl AttachOptions {
    /// Builds options with the default holder and drain.
    pub fn new(surface: SurfaceId, label: Option<String>, takeover: bool) -> Self {
        Self {
            surface,
            label,
            takeover,
            holder: DEFAULT_HOLDER.to_owned(),
            drain: ATTACH_DRAIN,
        }
    }
}

/// The one document an attach prints. It has no token field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachGrant {
    /// The surface the attach holds.
    pub surface_id: SurfaceId,
    /// The owner view.
    pub owner: SessionOwner,
    /// The loopback endpoint with `access: owner`.
    pub endpoint: OrchestratorEndpoint,
    /// When the lease goes stale if the holder stops.
    pub expires_at: Timestamp,
    /// Whether the home accepted this surface as the owner: `published`, or the reason the
    /// attach stayed node-local (`no_agent`, `not_held`). A node-local grant is not the home
    /// owner, so a surface must not claim to write on its strength alone (ss-267).
    pub publish: &'static str,
}

/// A held node-local lease. Dropping it does not release; call [`AttachHold::release`].
#[derive(Debug)]
pub struct AttachHold {
    path: PathBuf,
    record: AttachLeaseRecord,
    grant: AttachGrant,
    /// Where the running agent listens, and the session this hold publishes to the home.
    publish: Option<PublishTarget>,
    /// What the attach is doing now, set by the app through [`AttachHold::activity_handle`].
    activity: ActivityCell,
    /// The activity last stored on the home.
    reported: SurfaceActivity,
    /// Another surface took the published owner over; this hold must stop, not steal it back.
    owner_lost: bool,
}

/// What a heartbeat answer asks the hold to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatFollowup {
    /// The home still records this surface as the owner (or is unreachable): retry next beat.
    None,
    /// The home lost the row: publish once more, without a takeover.
    Republish,
    /// Another surface holds the session: stop.
    OwnerLost,
}

/// Decides the follow-up of one `OwnerHeartbeat` answer. A republish is never a takeover, so
/// it cannot replace another surface's owner and cannot bump the epoch on every beat.
fn heartbeat_followup(answer: Option<&SocketResponse>) -> HeartbeatFollowup {
    match answer {
        Some(SocketResponse::Owner {
            status: OwnerStatus::Lost,
            ..
        }) => HeartbeatFollowup::Republish,
        Some(SocketResponse::Owner {
            status: OwnerStatus::Conflict,
            ..
        }) => HeartbeatFollowup::OwnerLost,
        _ => HeartbeatFollowup::None,
    }
}

/// The re-publish after a `Lost` heartbeat: never `takeover: true`.
fn republish_request(
    surface: SurfaceId,
    session: SessionId,
    label: Option<String>,
    activity: SurfaceActivity,
) -> SocketRequest {
    SocketRequest::OwnerPublish {
        surface,
        session,
        label,
        takeover: false,
        activity,
    }
}

/// Encodes an activity for the shared atomic.
fn activity_code(activity: SurfaceActivity) -> u8 {
    match activity {
        SurfaceActivity::Idle => 0,
        SurfaceActivity::Working => 1,
        SurfaceActivity::Waiting => 2,
    }
}

fn activity_from_code(code: u8) -> SurfaceActivity {
    match code {
        1 => SurfaceActivity::Working,
        2 => SurfaceActivity::Waiting,
        _ => SurfaceActivity::Idle,
    }
}

/// A shared, lock-free cell for the attach's current activity.
#[derive(Debug, Clone, Default)]
pub struct ActivityCell(Arc<AtomicU8>);

impl ActivityCell {
    /// Records the current activity.
    pub fn set(&self, activity: SurfaceActivity) {
        self.0.store(activity_code(activity), Ordering::SeqCst);
    }

    /// Reads the current activity.
    pub fn get(&self) -> SurfaceActivity {
        activity_from_code(self.0.load(Ordering::SeqCst))
    }
}

/// Parses one control line the app writes to the attach's stdin: `activity <idle|working|waiting>`.
///
/// Anything else (including a blank line) is ignored, so an older app that writes nothing
/// keeps the attach `idle`.
pub fn parse_activity_line(line: &str) -> Option<SurfaceActivity> {
    match line.trim().strip_prefix("activity")?.trim() {
        "idle" => Some(SurfaceActivity::Idle),
        "working" | "running" => Some(SurfaceActivity::Working),
        "waiting" => Some(SurfaceActivity::Waiting),
        _ => None,
    }
}

/// The running agent a hold publishes its ownership through.
#[derive(Debug, Clone)]
struct PublishTarget {
    state_dir: PathBuf,
    session: SessionId,
}

impl PublishTarget {
    fn send(&self, request: &SocketRequest, timeout: Duration) -> Option<SocketResponse> {
        owner_over_socket(&self.state_dir, request, timeout)
    }
}

/// The surface kind an attach records: the StackSpirit Desktop holder is `desktop`.
fn attach_kind(holder: &str) -> SurfaceKind {
    if holder.eq_ignore_ascii_case(DEFAULT_HOLDER) {
        SurfaceKind::Desktop
    } else {
        SurfaceKind::DesktopUi
    }
}

fn refused(code: &str, message: impl Into<String>) -> OrchestratorError {
    OrchestratorError::new(code, message, false)
}

fn lease_path(host_dir: &Path) -> PathBuf {
    host_dir.join(ATTACH_LEASE_FILE)
}

fn read_lease(path: &Path) -> Result<Option<AttachLeaseRecord>, OrchestratorError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            // A corrupt record cannot name a live holder; treat it as absent.
            .or(Ok(None)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(refused("config_invalid", "the attach lease record is not readable")),
    }
}

fn write_lease(path: &Path, record: &AttachLeaseRecord) -> Result<(), OrchestratorError> {
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|_| refused("config_invalid", "the attach lease record could not be encoded"))?;
    write_atomic_private(path, &bytes)
        .map_err(|_| refused("config_invalid", "the attach lease record could not be written"))
}

impl OrchestratorHost {
    /// Whether a live node-local attach lease is held by `surface`.
    pub(crate) fn lease_held_by(&self, name: &str, surface: &SurfaceId) -> bool {
        let Ok(dir) = Self::dir(&self.state_dir, name) else {
            return false;
        };
        matches!(read_lease(&lease_path(&dir)), Ok(Some(lease))
            if &lease.surface == surface && lease.is_live_at(Timestamp::now()))
    }

    /// Explicitly releases the recorded node-local attach of `name`: clears the owner the
    /// attach published on the home (through the running agent), then removes the local record.
    /// This is the only release path; closing an attach never calls it. Returns whether a
    /// record existed.
    pub fn release_attach(&self, name: &str) -> Result<bool, OrchestratorError> {
        crate::orchestrator::validate_name(name)?;
        let dir = Self::dir(&self.state_dir, name)?;
        let path = lease_path(&dir);
        let Some(record) = read_lease(&path)? else {
            return Ok(false);
        };
        if let Ok(endpoint) = self.endpoint_local(name) {
            let target = PublishTarget {
                state_dir: self.state_dir.clone(),
                session: endpoint.session_id,
            };
            let _ = target.send(
                &SocketRequest::OwnerRelease {
                    surface: record.surface.clone(),
                    session: target.session.clone(),
                },
                OWNER_TICK_TIMEOUT,
            );
        }
        let _ = fs::remove_file(&path);
        Ok(true)
    }

    /// Acquires the node-local lease for a co-located attach and builds the grant.
    ///
    /// Refuses with a typed error when the orchestrator is stopped (`orchestrator_stopped`),
    /// has no paired surface bound to its session (`not_owning_surface`), reports a live
    /// session that is not the paired one (`session_mismatch`), or another surface holds a
    /// live lease and `takeover` is false (`lease_conflict`).
    pub fn attach(&self, name: &str, options: &AttachOptions) -> Result<AttachHold, OrchestratorError> {
        crate::orchestrator::validate_name(name)?;
        validate_surface_id(&options.surface)
            .map_err(|_| refused("invalid_surface", "the surface id must be a 26-character ULID"))?;
        let holder = options.holder.trim();
        if holder.is_empty() || holder.len() > 64 || holder.chars().any(char::is_control) {
            return Err(refused(
                "invalid_input",
                "an attach needs a short, printable holder name",
            ));
        }
        let mut endpoint = self.endpoint_local(name)?;
        if !matches!(
            endpoint.state,
            OrchestratorNodeState::Running | OrchestratorNodeState::Degraded
        ) || endpoint.url.is_none()
            || endpoint.auth.is_none()
        {
            return Err(refused(
                "orchestrator_stopped",
                format!("orchestrator {name} has no live app endpoint to attach to; resume it first"),
            ));
        }
        let binding = self.resolve_current_binding(name)?.ok_or_else(|| {
            refused(
                "not_owning_surface",
                format!("orchestrator {name} has no paired surface bound to its session"),
            )
        })?;
        if binding.session != endpoint.session_id {
            return Err(refused(
                "session_mismatch",
                format!("orchestrator {name}: the live app serves a session that is no longer the paired one"),
            ));
        }
        if endpoint.native_session_id.is_none() {
            return Err(refused(
                "session_mismatch",
                format!("orchestrator {name}: the live app reports no session to attach to"),
            ));
        }

        let dir = Self::dir(&self.state_dir, name)?;
        let path = lease_path(&dir);
        let now = Timestamp::now();
        let previous = read_lease(&path)?;
        let mut epoch = 1;
        let mut drain_pid = None;
        if let Some(previous) = previous.as_ref() {
            epoch = previous.epoch.saturating_add(1);
            let other = previous.surface != options.surface;
            if previous.is_live_at(now) && other {
                if !options.takeover {
                    return Err(refused(
                        "lease_conflict",
                        format!("another surface holds orchestrator {name}; confirm a takeover to replace it"),
                    ));
                }
                if previous.pid != std::process::id() {
                    drain_pid = Some(previous.pid);
                }
            }
        }
        let node = endpoint
            .node
            .clone()
            .or_else(|| NodeName::parse("local").ok())
            .ok_or_else(|| refused("config_invalid", "the node name is not usable"))?;
        let kind = attach_kind(holder);
        let label = options
            .label
            .clone()
            .or_else(|| (kind == SurfaceKind::Desktop).then(|| format!("StackSpirit Desktop · {node}")));
        // Publish to the home first: a live owner there that is not confirmed as a takeover
        // refuses the attach before anything is written, so there is one writer.
        let publish = PublishTarget {
            state_dir: self.state_dir.clone(),
            session: endpoint.session_id.clone(),
        };
        let mut published = None;
        let mut publishing = None;
        let mut publish_outcome = "no_agent";
        match publish.send(
            &SocketRequest::OwnerPublish {
                surface: options.surface.clone(),
                session: publish.session.clone(),
                label: label.clone(),
                takeover: options.takeover,
                activity: SurfaceActivity::Idle,
            },
            PUBLISH_TIMEOUT,
        ) {
            Some(SocketResponse::Owner {
                status: OwnerStatus::Held,
                epoch,
                ..
            }) => {
                published = Some(epoch);
                publishing = Some(publish);
                publish_outcome = "published";
            }
            Some(SocketResponse::Owner {
                status: OwnerStatus::Conflict,
                holder,
                message,
                ..
            }) => {
                let by = holder.or(message).unwrap_or_else(|| "another surface".to_owned());
                return Err(refused(
                    "lease_conflict",
                    format!("{by} holds orchestrator {name} on the home; confirm a takeover to replace it"),
                ));
            }
            // No running agent, a home that is offline or an older home: stay node-local.
            // The grant says so (`publish`), so the app never mistakes it for the home owner.
            Some(_) => publish_outcome = "not_held",
            None => {}
        }
        let record = AttachLeaseRecord {
            surface: options.surface.clone(),
            kind,
            label,
            holder: holder.to_owned(),
            pid: std::process::id(),
            epoch,
            acquired_at: now,
            heartbeat_at: now,
        };
        let withdraw = |publishing: &Option<PublishTarget>| {
            if let Some(target) = publishing {
                let _ = target.send(
                    &SocketRequest::OwnerRelease {
                        surface: options.surface.clone(),
                        session: target.session.clone(),
                    },
                    OWNER_TICK_TIMEOUT,
                );
            }
        };
        if let Err(error) = write_lease(&path, &record) {
            withdraw(&publishing);
            return Err(error);
        }
        if read_lease(&path)?.as_ref() != Some(&record) {
            withdraw(&publishing);
            return Err(refused(
                "lease_conflict",
                format!("another surface took orchestrator {name} while this attach was starting"),
            ));
        }
        if let Some(pid) = drain_pid {
            // Cooperative drain: the replaced holder sees the new surface and exits.
            let deadline = Instant::now() + options.drain;
            while Instant::now() < deadline && process_alive(pid) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        let owner = SessionOwner {
            session_id: endpoint.session_id.clone(),
            surface_id: Some(options.surface.clone()),
            kind: record.kind,
            label: record.label.clone(),
            holder: record.holder.clone(),
            node,
            mode: OwnershipMode::Interactive,
            state: OwnershipState::Active,
            activity: SurfaceActivity::Idle,
            // The home's owner epoch is the one the owner view shows once it is published.
            epoch: published.unwrap_or(epoch),
            acquired_at: now,
            heartbeat_at: now,
            expires_at: None,
        };
        endpoint.owner = Some(owner.clone());
        endpoint.access = EndpointAccess::Owner;
        let grant = AttachGrant {
            surface_id: options.surface.clone(),
            owner,
            endpoint,
            expires_at: now.plus(ATTACH_STALE_AFTER),
            publish: publish_outcome,
        };
        Ok(AttachHold {
            path,
            record,
            grant,
            publish: publishing,
            activity: ActivityCell::default(),
            reported: SurfaceActivity::Idle,
            owner_lost: false,
        })
    }
}

impl AttachHold {
    /// The grant document to print once.
    pub fn grant(&self) -> &AttachGrant {
        &self.grant
    }

    /// The lease epoch this hold acquired.
    pub fn epoch(&self) -> u64 {
        self.record.epoch
    }

    /// Returns whether this hold is still the recorded holder.
    pub fn is_current(&self) -> bool {
        matches!(read_lease(&self.path), Ok(Some(current))
            if current.surface == self.record.surface && current.epoch == self.record.epoch)
    }

    /// Refreshes the heartbeat, or reports `lease_lost` when another surface replaced it.
    pub fn heartbeat(&mut self) -> Result<(), OrchestratorError> {
        if !self.is_current() {
            return Err(refused("lease_lost", "another surface replaced this attach lease"));
        }
        self.record.heartbeat_at = Timestamp::now();
        write_lease(&self.path, &self.record)?;
        self.reported = self.activity.get();
        self.publish_heartbeat();
        Ok(())
    }

    /// The cell the app writes the attach's activity into; the next beat stores it on the home.
    pub fn activity_handle(&self) -> ActivityCell {
        self.activity.clone()
    }

    /// Whether this hold's ownership is published to the home.
    pub fn is_published(&self) -> bool {
        self.publish.is_some()
    }

    /// Refreshes the published owner. The agent's own 5 s heartbeat is the only loop; the
    /// home runs none. A home that lost the row is told again (takeover: we hold locally);
    /// an offline home is retried on the next beat.
    fn publish_heartbeat(&mut self) {
        let Some(target) = &self.publish else { return };
        let surface = self.record.surface.clone();
        let session = target.session.clone();
        let activity = self.activity.get();
        self.reported = activity;
        let answer = target.send(
            &SocketRequest::OwnerHeartbeat {
                surface: surface.clone(),
                session: session.clone(),
                activity,
            },
            OWNER_TICK_TIMEOUT,
        );
        match heartbeat_followup(answer.as_ref()) {
            HeartbeatFollowup::None => {}
            HeartbeatFollowup::Republish => {
                let answer = target.send(
                    &republish_request(surface, session, self.record.label.clone(), activity),
                    OWNER_TICK_TIMEOUT,
                );
                // The home refuses a replace of another surface's owner row: that is a
                // takeover by someone else, and this hold stops instead of stealing it back.
                if matches!(
                    answer,
                    Some(SocketResponse::Owner {
                        status: OwnerStatus::Conflict,
                        ..
                    })
                ) {
                    self.owner_lost = true;
                }
            }
            HeartbeatFollowup::OwnerLost => self.owner_lost = true,
        }
    }

    /// Ends the hold without releasing anything.
    ///
    /// Closing stdin, a signal, a dropped SSH session and a crash all end here: the lease stays
    /// recorded on the home and in the node-local file, and turns `stale` once its heartbeats
    /// stop. Only another surface's takeover or an explicit [`AttachHold::release`] changes
    /// ownership.
    pub fn leave(self) {
        drop(self);
    }

    /// Explicitly releases the lease when it is still ours. A replaced lease is left to its
    /// new holder. Never called from a shutdown path.
    ///
    /// The published owner is cleared on the home first, so the home reports the previous
    /// surface again.
    pub fn release(self) {
        if let Some(target) = &self.publish {
            let _ = target.send(
                &SocketRequest::OwnerRelease {
                    surface: self.record.surface.clone(),
                    session: target.session.clone(),
                },
                OWNER_TICK_TIMEOUT,
            );
        }
        if self.is_current() {
            let _ = fs::remove_file(&self.path);
        }
    }

    /// Holds the lease until `stop` is set or the lease is lost.
    ///
    /// The lease file is re-read every [`ATTACH_WATCH_TICK`] so a takeover is noticed within
    /// the drain; the heartbeat is written every `interval`. Returns `Ok(())` on a stop and
    /// `lease_lost` on a replacement.
    pub fn hold(&mut self, interval: Duration, stop: &AtomicBool) -> Result<(), OrchestratorError> {
        let mut last = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(ATTACH_WATCH_TICK.min(interval));
            if stop.load(Ordering::SeqCst) {
                break;
            }
            if !self.is_current() || self.owner_lost {
                return Err(refused("lease_lost", "another surface replaced this attach lease"));
            }
            // An activity change is stored on the home at once, not on the next 5 s beat.
            if last.elapsed() >= interval || self.activity.get() != self.reported {
                self.heartbeat()?;
                last = Instant::now();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(status: OwnerStatus) -> SocketResponse {
        SocketResponse::Owner {
            status,
            epoch: 3,
            holder: Some("someone".to_owned()),
            message: None,
        }
    }

    #[test]
    fn lost_heartbeat_republishes_once_without_takeover() {
        assert_eq!(
            heartbeat_followup(Some(&owner(OwnerStatus::Lost))),
            HeartbeatFollowup::Republish
        );
        let request = republish_request(SurfaceId("s".to_owned()), SessionId::new(), None, SurfaceActivity::Idle);
        assert!(matches!(request, SocketRequest::OwnerPublish { takeover: false, .. }));
    }

    #[test]
    fn conflict_after_another_takeover_stops_the_hold() {
        assert_eq!(
            heartbeat_followup(Some(&owner(OwnerStatus::Conflict))),
            HeartbeatFollowup::OwnerLost
        );
        assert_eq!(
            heartbeat_followup(Some(&owner(OwnerStatus::Held))),
            HeartbeatFollowup::None
        );
        assert_eq!(heartbeat_followup(None), HeartbeatFollowup::None);
    }
}
