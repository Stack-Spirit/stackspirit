//! `wait_reasons`: every skipped queued job carries the real reason, never a guessed slot shortage.

use std::collections::{BTreeMap, HashMap};

use stackspirit_graph::{DispatchCaps, Graph, wait_reasons};
use stackspirit_protocol::{
    Edge, EdgeKind, Executor, Job, JobId, JobKind, JobLoop, JobState, OnQuota, Profile, ProjectName, QueueWaitKind,
    Role, Timestamp,
};

/// Builds a fixed timestamp for deterministic rows.
fn at(secs: i64) -> Timestamp {
    Timestamp::from_unix_secs(secs)
}

/// Parses a test executor.
fn executor(value: &str) -> Executor {
    Executor::parse(value).expect("test executor is valid")
}

/// Builds a role's single-rung profile.
fn one_rung(value: &str) -> Profile {
    Profile {
        ladder: vec![executor(value)],
        on_quota: OnQuota::NextThenProbeBack,
        node: None,
    }
}

/// Builds a job row with the dispatch-relevant fields.
fn job(id: &str, state: JobState, role: Role, profile: &str, priority: i32, created: i64, owns: &[&str]) -> Job {
    let id = JobId::parse(id).expect("test job id is valid");
    let project = ProjectName::parse("stackspirit").expect("test project name is valid");
    let kind = match role {
        Role::Verifier => JobKind::Verify,
        Role::Planner => JobKind::Plan,
        Role::Keeper => JobKind::Decision,
        Role::Worker => JobKind::Build,
    };
    Job {
        id: id.clone(),
        project,
        title: format!("job {id}"),
        kind,
        role,
        profile: profile.to_owned(),
        state,
        priority,
        needs: Vec::new(),
        owns: owns.iter().map(|pattern| (*pattern).to_owned()).collect(),
        reads: Vec::new(),
        brief: format!(".stackspirit/jobs/{id}/brief.md"),
        report: format!(".stackspirit/jobs/{id}/report.md"),
        gates: Vec::new(),
        loop_: JobLoop::default(),
        branch: Some(format!("job/{id}")),
        worktree: Some(format!("/tmp/wt/{id}")),
        attempts: 0,
        continues: 0,
        hang_restarts: 0,
        parked_reason: None,
        note: String::new(),
        created_by: "test".to_owned(),
        last_progress_at: None,
        state_changed_at: at(1_700_000_000),
        created_at: at(created),
        updated_at: at(1_700_000_000),
    }
}

/// Builds a graph from jobs without explicit edges.
fn graph_of(jobs: Vec<Job>) -> Graph {
    Graph::new(jobs, Vec::new()).expect("test graph is valid")
}

/// Builds caps with no provider or limit pressure.
fn caps(profiles: &[(&str, Profile)], free_workers: u32, free_verifiers: u32) -> DispatchCaps {
    DispatchCaps {
        free_workers,
        free_verifiers,
        provider_free: HashMap::new(),
        limited: HashMap::new(),
        profiles: profiles
            .iter()
            .map(|(name, profile)| ((*name).to_owned(), profile.clone()))
            .collect::<BTreeMap<_, _>>(),
        now: at(1_700_000_500),
        overrides: HashMap::new(),
    }
}

fn worker_profile() -> [(&'static str, Profile); 1] {
    [("worker", one_rung("claude-code:claude-sonnet-5-5@medium"))]
}

fn ready(name: &str, owns: &[&str]) -> Job {
    job(name, JobState::Ready, Role::Worker, "worker", 1, 100, owns)
}

#[test]
fn owns_conflict_with_free_workers_names_the_running_job_not_slots() {
    let running = job(
        "ss-250-browser",
        JobState::Running,
        Role::Worker,
        "worker",
        1,
        10,
        &["crates/spirit-core/**", "docs/**"],
    );
    let waiting = ready("ss-249-polish", &["crates/spirit-core/**", "packages/ui/**"]);
    let graph = graph_of(vec![running.clone(), waiting.clone()]);
    let jobs = vec![running.clone(), waiting.clone()];

    let waits = wait_reasons(&graph, &jobs, &caps(&worker_profile(), 2, 0));

    let wait = waits.get(&waiting.id).expect("waiting job has a reason");
    assert_eq!(wait.kind, QueueWaitKind::Owns);
    assert_eq!(wait.with, vec!["ss-250-browser".to_owned()]);
    assert_eq!(wait.detail.as_deref(), Some("crates/spirit-core/**"));
    assert!(!waits.contains_key(&running.id));
}

#[test]
fn two_ready_jobs_with_overlapping_owns_block_the_later_one() {
    let first = job("aa-first", JobState::Ready, Role::Worker, "worker", 5, 100, &["src/**"]);
    let second = job(
        "bb-second",
        JobState::Ready,
        Role::Worker,
        "worker",
        1,
        100,
        &["src/lib/**"],
    );
    let graph = graph_of(vec![first.clone(), second.clone()]);

    let waits = wait_reasons(&graph, &[], &caps(&worker_profile(), 3, 0));

    assert!(!waits.contains_key(&first.id));
    let wait = &waits[&second.id];
    assert_eq!(wait.kind, QueueWaitKind::Owns);
    assert_eq!(wait.with, vec!["aa-first".to_owned()]);
}

#[test]
fn slots_only_when_no_free_worker() {
    let waiting = ready("ss-1-a", &["a/**"]);
    let graph = graph_of(vec![waiting.clone()]);

    let waits = wait_reasons(&graph, &[], &caps(&worker_profile(), 0, 0));
    assert_eq!(waits[&waiting.id].kind, QueueWaitKind::Slots);

    let waits = wait_reasons(&graph, &[], &caps(&worker_profile(), 1, 0));
    assert!(waits.is_empty(), "a dispatchable job has no wait reason");
}

#[test]
fn empty_verifier_pool_is_slots_for_a_verifier() {
    let verify = job(
        "ss-1-verify-1",
        JobState::Ready,
        Role::Verifier,
        "verifier",
        1,
        100,
        &[],
    );
    let graph = graph_of(vec![verify.clone()]);
    let profiles = [("verifier", one_rung("claude-code:claude-sonnet-5-5@medium"))];

    let waits = wait_reasons(&graph, &[], &caps(&profiles, 4, 0));
    assert_eq!(waits[&verify.id].kind, QueueWaitKind::Slots);
}

#[test]
fn unmet_needs_name_the_dependency() {
    let upstream = job(
        "ss-248-takeover",
        JobState::Running,
        Role::Worker,
        "worker",
        1,
        10,
        &["x/**"],
    );
    let done = job("ss-247-done", JobState::Done, Role::Worker, "worker", 1, 5, &["y/**"]);
    let mut pending = job(
        "ss-252-next",
        JobState::Pending,
        Role::Worker,
        "worker",
        1,
        100,
        &["z/**"],
    );
    pending.needs = vec![upstream.id.clone(), done.id.clone()];
    let edges = vec![
        Edge {
            src: pending.id.clone(),
            dst: upstream.id.clone(),
            kind: EdgeKind::Needs,
        },
        Edge {
            src: pending.id.clone(),
            dst: done.id.clone(),
            kind: EdgeKind::Needs,
        },
    ];
    let graph = Graph::new(vec![upstream, done, pending.clone()], edges).expect("graph");

    let waits = wait_reasons(&graph, &[], &caps(&worker_profile(), 2, 0));

    let wait = &waits[&pending.id];
    assert_eq!(wait.kind, QueueWaitKind::Deps);
    assert_eq!(wait.with, vec!["ss-248-takeover".to_owned()]);
}

#[test]
fn missing_profile_names_the_profile() {
    let waiting = job("ss-1-a", JobState::Ready, Role::Worker, "ghost", 1, 100, &[]);
    let graph = graph_of(vec![waiting.clone()]);

    let waits = wait_reasons(&graph, &[], &caps(&worker_profile(), 2, 0));
    assert_eq!(waits[&waiting.id].kind, QueueWaitKind::Profile);
    assert_eq!(waits[&waiting.id].with, vec!["ghost".to_owned()]);
}

#[test]
fn limited_provider_is_a_limit_wait() {
    let waiting = ready("ss-1-a", &[]);
    let graph = graph_of(vec![waiting.clone()]);
    let mut limited = caps(&worker_profile(), 2, 0);
    limited.limited.insert("claude".to_owned(), None);

    let waits = wait_reasons(&graph, &[], &limited);
    assert_eq!(waits[&waiting.id].kind, QueueWaitKind::Limit);
    assert_eq!(waits[&waiting.id].with, vec!["claude".to_owned()]);
}

#[test]
fn exhausted_provider_is_a_provider_wait() {
    let waiting = ready("ss-1-a", &[]);
    let graph = graph_of(vec![waiting.clone()]);
    let mut exhausted = caps(&worker_profile(), 2, 0);
    exhausted.provider_free.insert("claude".to_owned(), 0);

    let waits = wait_reasons(&graph, &[], &exhausted);
    assert_eq!(waits[&waiting.id].kind, QueueWaitKind::Provider);
    assert_eq!(waits[&waiting.id].with, vec!["claude".to_owned()]);
}
