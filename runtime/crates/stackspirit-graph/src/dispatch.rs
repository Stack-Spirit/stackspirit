//! Deterministic dispatch planning: slots, provider budgets, profiles and ownership locks.
//! Spec: `docs/design/crates/stackspirit-graph.md` §5.
//!
//! [`plan_dispatch`] only plans: it mutates no job, starts no run and keeps no state between
//! calls. The caller applies each [`DispatchChoice`] as a `Dispatched` event.

use std::collections::{BTreeMap, HashMap};

use stackspirit_protocol::{
    Executor, Job, JobId, JobState, NodeName, Profile, QueueWait, QueueWaitKind, Role, Timestamp,
};

use crate::graph::Graph;
use crate::owns::{OwnsLocks, owns_overlap};

/// The capacity available to one dispatch plan.
#[derive(Debug, Clone)]
pub struct DispatchCaps {
    /// Idle worker slots for worker-role jobs.
    pub free_workers: u32,
    /// Idle verifier slots for verifier-role jobs.
    pub free_verifiers: u32,
    /// Remaining concurrent sessions per provider; a missing key means unlimited.
    pub provider_free: HashMap<String, u32>,
    /// Providers currently limited and when they reset; a missing key means not limited.
    pub limited: HashMap<String, Option<Timestamp>>,
    /// Configured profiles by name.
    pub profiles: BTreeMap<String, Profile>,
    /// Instant used to decide whether a limit has expired.
    pub now: Timestamp,
    /// Per-job executor pins (`stackspirit job set-executor`); a pinned job dispatches on its pin
    /// instead of its profile ladder, and waits while the pin's provider is limited.
    pub overrides: HashMap<JobId, Executor>,
}

/// One job selected for dispatch and the executor it should run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchChoice {
    /// The ready job to dispatch.
    pub job_id: JobId,
    /// Executor picked from the job's profile ladder.
    pub executor: Executor,
    /// Index of the picked rung in the profile ladder.
    pub rung: u32,
    /// Provider key of the picked executor, used for limits.
    pub provider: String,
    /// Node the profile pins, or `None` for the local node.
    pub node: Option<NodeName>,
}

/// Returns true when one job of `role` is actually running.
///
/// The caller (tick step 8) passes every graph job in `running`, not just live rows. Only
/// [`JobState::Running`] means the job's run is active, so a `Ready` row of the same role must
/// not block itself or later candidates.
fn role_is_running(running: &[Job], role: Role) -> bool {
    running
        .iter()
        .any(|job| job.role == role && job.state == JobState::Running)
}

/// Plans which ready jobs to dispatch now, in acceptance order.
///
/// Candidates run by priority (descending), creation time (ascending) and id (ascending).
/// A candidate is skipped when its role has no free slot, when its profile is missing, when
/// every rung is limited, when its provider has no capacity, or when its ownership patterns
/// overlap a running job or a choice already made. Planner and keeper jobs consume no slot,
/// but at most one of each role is chosen per call and none is chosen while a job of that
/// role is actually [`JobState::Running`]. Non-running rows in `running` (including ready
/// planner or keeper jobs) do not block their role. Accepted choices keep their lock for the
/// rest of the call.
pub fn plan_dispatch(graph: &Graph, running: &[Job], caps: &DispatchCaps) -> Vec<DispatchChoice> {
    plan(graph, running, caps, &mut BTreeMap::new())
}

/// Explains why each queued job is not being dispatched right now.
///
/// Runs the same planning pass as [`plan_dispatch`] and returns a [`QueueWait`] for every
/// `Ready` job it skips, plus a `deps` reason for every `Pending` job with unmet `needs`.
/// Jobs the plan would dispatch have no entry. `slots` is only reported when the role has no
/// free slot; an ownership conflict names the blocking jobs and the overlapping globs.
pub fn wait_reasons(graph: &Graph, running: &[Job], caps: &DispatchCaps) -> BTreeMap<JobId, QueueWait> {
    let mut waits = BTreeMap::new();
    plan(graph, running, caps, &mut waits);
    for job in graph.jobs().filter(|job| job.state == JobState::Pending) {
        let unmet: Vec<String> = graph
            .needs_of(&job.id)
            .into_iter()
            .filter(|need| need.state != JobState::Done)
            .map(|need| need.id.to_string())
            .collect();
        if !unmet.is_empty() {
            waits.insert(
                job.id.clone(),
                QueueWait {
                    kind: QueueWaitKind::Deps,
                    with: unmet,
                    detail: None,
                },
            );
        }
    }
    waits
}

fn plan(
    graph: &Graph,
    running: &[Job],
    caps: &DispatchCaps,
    waits: &mut BTreeMap<JobId, QueueWait>,
) -> Vec<DispatchChoice> {
    let mut candidates: Vec<&Job> = graph.jobs().filter(|job| job.state == JobState::Ready).collect();
    candidates.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut locks = OwnsLocks::from_running(running, graph);
    let mut free_workers = caps.free_workers;
    let mut free_verifiers = caps.free_verifiers;
    let mut provider_left = caps.provider_free.clone();
    let mut planner_running = role_is_running(running, Role::Planner);
    let mut keeper_running = role_is_running(running, Role::Keeper);
    let mut planner_chosen = false;
    let mut keeper_chosen = false;
    let mut choices = Vec::new();

    for job in candidates {
        let single_role_busy = match job.role {
            Role::Worker if free_workers == 0 => Some(None),
            Role::Verifier if free_verifiers == 0 => Some(None),
            Role::Planner if planner_running || planner_chosen => Some(Some("planner already running")),
            Role::Keeper if keeper_running || keeper_chosen => Some(Some("keeper already running")),
            _ => None,
        };
        if let Some(detail) = single_role_busy {
            waits.insert(
                job.id.clone(),
                QueueWait {
                    kind: QueueWaitKind::Slots,
                    with: Vec::new(),
                    detail: detail.map(str::to_owned),
                },
            );
            continue;
        }

        let Some(profile) = caps.profiles.get(&job.profile) else {
            waits.insert(
                job.id.clone(),
                QueueWait {
                    kind: QueueWaitKind::Profile,
                    with: vec![job.profile.clone()],
                    detail: None,
                },
            );
            continue;
        };
        let (rung, executor) = match caps.overrides.get(&job.id) {
            Some(pin) => {
                let blocked = match caps.limited.get(&pin.provider()) {
                    Some(None) => true,
                    Some(Some(resets_at)) => *resets_at > caps.now,
                    None => false,
                };
                if blocked {
                    waits.insert(job.id.clone(), limit_wait(&[pin.provider()]));
                    continue;
                }
                let rung = profile.ladder.iter().position(|rung| rung == pin).unwrap_or(0);
                (rung, pin)
            }
            None => match profile.pick(&caps.limited, caps.now) {
                Some(picked) => picked,
                None => {
                    waits.insert(job.id.clone(), limit_wait(&ladder_providers(profile)));
                    continue;
                }
            },
        };
        let provider = executor.provider();
        if provider_left.get(&provider).is_some_and(|left| *left == 0) {
            waits.insert(
                job.id.clone(),
                QueueWait {
                    kind: QueueWaitKind::Provider,
                    with: vec![provider],
                    detail: None,
                },
            );
            continue;
        }
        if let Err(holders) = locks.try_acquire(job, graph) {
            waits.insert(job.id.clone(), owns_wait(job, &holders, graph, running));
            continue;
        }

        if let Some(left) = provider_left.get_mut(&provider) {
            *left -= 1;
        }
        match job.role {
            Role::Worker => free_workers -= 1,
            Role::Verifier => free_verifiers -= 1,
            Role::Planner => {
                planner_chosen = true;
                planner_running = true;
            }
            Role::Keeper => {
                keeper_chosen = true;
                keeper_running = true;
            }
        }

        choices.push(DispatchChoice {
            job_id: job.id.clone(),
            executor: executor.clone(),
            rung: u32::try_from(rung).unwrap_or(u32::MAX),
            provider,
            node: profile.node.clone(),
        });
    }

    choices
}

/// Providers of a profile's ladder, first occurrence order.
fn ladder_providers(profile: &Profile) -> Vec<String> {
    let mut providers: Vec<String> = Vec::new();
    for rung in &profile.ladder {
        let provider = rung.provider();
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    providers
}

fn limit_wait(providers: &[String]) -> QueueWait {
    QueueWait {
        kind: QueueWaitKind::Limit,
        with: providers.to_vec(),
        detail: None,
    }
}

/// Builds the `owns` reason: the blocking jobs and the candidate's globs that overlap them.
fn owns_wait(job: &Job, holders: &[JobId], graph: &Graph, running: &[Job]) -> QueueWait {
    let mut globs: Vec<String> = Vec::new();
    for holder in holders {
        let owns = graph
            .job(holder)
            .or_else(|| running.iter().find(|candidate| &candidate.id == holder))
            .map(|found| found.owns.as_slice())
            .unwrap_or_default();
        for pattern in &job.owns {
            if owns_overlap(std::slice::from_ref(pattern), owns) && !globs.contains(pattern) {
                globs.push(pattern.clone());
            }
        }
    }
    QueueWait {
        kind: QueueWaitKind::Owns,
        with: holders.iter().map(ToString::to_string).collect(),
        detail: (!globs.is_empty()).then(|| globs.join(", ")),
    }
}
