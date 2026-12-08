//! Project card builders for [`super::build_snapshot`].
//!
//! The card is derived from one bound project handle. Fleet reads open each project
//! database read-only in turn (never two at once), as the split-store rule requires.

use std::collections::BTreeMap;

use stackspirit_protocol::{
    BlockedJobCard, Evidence, GateFailureCard, GateKind, InboxItem, InboxState, Job, JobState, LedgerKind, MergeCard,
    ProjectEntry, ProjectName, ProjectSnapshot, ProjectState, QueueJobCard, QueueWait, QueueWaitKind, RunningJobCard,
    Timestamp,
};
use stackspirit_store::{CostGroup, CostQuery, JobFilter, LedgerFilter, Store};

use crate::CoreError;
use crate::deps::Deps;
use crate::vault::Redactor;

/// One project's card plus the inbox rows that belong to it.
///
/// The inbox rows stay raw here; the snapshot writer redacts and truncates them when it
/// builds [`stackspirit_protocol::InboxSummary`] values.
pub(crate) struct ProjectRead {
    /// The snapshot card.
    pub card: ProjectSnapshot,
    /// Open project and matching node inbox rows.
    pub inbox: Vec<InboxItem>,
    /// Consecutive failed L1 ticks recorded in the project's `l1-supervisor` loop row.
    pub fail_streak: u32,
}

/// Builds one project's snapshot card from a bound store.
///
/// `deps` supplies the node name and the redactor; `store` must be bound to `project`.
/// `project` is the registry entry, so state, weight and pause reason come from the real
/// registry row rather than a schema default.
pub(crate) fn project_read(
    deps: &Deps,
    redactor: &Redactor,
    store: &Store,
    project: &ProjectEntry,
    now: Timestamp,
) -> Result<ProjectRead, CoreError> {
    let jobs_by_state = store.count_jobs_by_state(Some(&project.name))?;
    let jobs = store.list_jobs(&JobFilter {
        project: Some(project.name.clone()),
        ..JobFilter::default()
    })?;
    let open_runs = store.open_runs()?;

    // Pending jobs must show the ladder they will dispatch on now, not the startup one.
    let project_root = (project.name == deps.config.project.name).then(|| std::path::PathBuf::from(&project.path));
    let config = crate::capacity::reload::live_config(deps, project_root.as_deref());
    let mut running = Vec::new();
    for job in jobs.iter().filter(|job| job.state.holds_lock()) {
        let run = open_runs.iter().rev().find(|run| run.job_id.as_ref() == Some(&job.id));
        let (executor, node, started_at, last_event_age_secs, session_id) = match run {
            Some(run) => {
                let last_event_age = match &run.session_id {
                    Some(session_id) => store
                        .session(session_id)?
                        .map(|session| now.since(session.updated_at).as_secs()),
                    None => None,
                };
                (
                    run.executor.as_ref().map(ToString::to_string),
                    run.node.clone(),
                    run.started_at,
                    last_event_age,
                    run.session_id.clone(),
                )
            }
            None => (None, deps.node.clone(), job.state_changed_at, None, None),
        };
        let usage = run.map(|run| run_usage_fields(deps, store, run)).transpose()?;
        let usage = usage.unwrap_or_default();
        running.push(RunningJobCard {
            job: job.id.clone(),
            kind: job.kind,
            role: job.role,
            executor,
            node,
            age_secs: now.since(started_at).as_secs(),
            last_event_age_secs,
            session_id,
            tokens_input: usage.tokens_input,
            tokens_output: usage.tokens_output,
            tokens_cache_read: usage.tokens_cache_read,
            context_window: usage.context_window,
            cost_usd: usage.cost_usd,
            billing_mode: usage.billing_mode,
        });
    }
    running.sort_by(|left, right| left.job.cmp(&right.job));

    let retired = retired_children(jobs.iter().map(|job| (job.id.as_str(), job.state)));
    let mut blocked = Vec::new();
    for job in jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Parked | JobState::Failed))
        .filter(|job| !retired.contains(job.id.as_str()))
        .filter(|job| !replaced_by_decision(job, &jobs))
    {
        blocked.push(BlockedJobCard {
            job: job.id.clone(),
            state: job.state,
            reason: blocked_reason(job),
            detail: summarize(redactor, &job.note),
            since: job.state_changed_at,
        });
    }
    blocked.sort_by(|left, right| left.job.cmp(&right.job));

    let mut queued: Vec<&Job> = jobs
        .iter()
        .filter(|job| {
            matches!(
                job.state,
                JobState::Pending | JobState::Ready | JobState::Parked | JobState::Stalled
            )
        })
        .collect();
    queued.sort_by(|left, right| {
        right
            .priority
            .cmp(&left.priority)
            .then_with(|| left.created_at.cmp(&right.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    queued.truncate(200);
    // `None` when the dispatcher inputs cannot be read: no reason beats a wrong one.
    let waits = queue_waits(deps, store, &config, &jobs, &open_runs, now).ok();
    let queue = queued
        .into_iter()
        .map(|job| {
            Ok(QueueJobCard {
                job: job.id.clone(),
                title: full_title(redactor, &job.title),
                kind: job.kind,
                role: job.role,
                priority: job.priority,
                state: job.state,
                age_secs: now.since(job.created_at).as_secs(),
                waiting_reason: waiting_reason(redactor, job),
                wait_reason: waits.as_ref().and_then(|waits| wait_for(redactor, job, waits)),
                needs: store.needs_of(&job.id)?,
                planned_executor: planned_executor(store, config.as_ref(), job, now)?,
            })
        })
        .collect::<Result<Vec<_>, CoreError>>()?;

    // `latest_gate_results` only sees the newest attempt. The card is specified as the last
    // 10 failures across the project, so walk every attempt the job has recorded. The newest
    // attempt is added as well, which keeps the card honest even if `job.attempts` is stale.
    let mut gate_failures = Vec::new();
    // Failures of jobs that are already done, cancelled or replanned are history, not
    // attention items, so they stay out of the live list.
    for job in jobs
        .iter()
        .filter(|job| !matches!(job.state, JobState::Done | JobState::Cancelled | JobState::Replanned))
    {
        let mut results = Vec::new();
        for attempt in 0..=job.attempts {
            results.extend(store.gate_results_for(&job.id, attempt)?);
        }
        for result in store.latest_gate_results(&job.id)? {
            if results.iter().all(|seen| seen.id != result.id) {
                results.push(result);
            }
        }
        for result in results {
            if result.passed {
                continue;
            }
            gate_failures.push(GateFailureCard {
                job: result.job_id.clone(),
                gate: gate_kind_name(result.gate.kind()).to_owned(),
                at: result.ts,
                evidence: summarize(redactor, &evidence_line(&result.evidence)),
            });
        }
    }
    gate_failures.sort_by_key(|failure| std::cmp::Reverse(failure.at));
    gate_failures.truncate(10);

    let last_merge = last_merge(store, &project.name, &jobs, redactor)?;
    let cost_today_usd = cost_today(store, &project.name, now)?;
    let inbox = store.list_inbox(Some(InboxState::Open))?;
    let fail_streak = store
        .loop_("l1-supervisor")?
        .map(|loop_| loop_.fail_streak)
        .unwrap_or(0);

    Ok(ProjectRead {
        card: ProjectSnapshot {
            name: project.name.clone(),
            path: project.path.clone(),
            state: project.state,
            weight: project.weight,
            paused_reason: project.paused_reason.clone(),
            jobs_by_state,
            running,
            blocked,
            queue,
            last_merge,
            gate_failures,
            cost_today_usd,
        },
        inbox,
        fail_streak,
    })
}

/// Live usage fields of one running card.
#[derive(Default)]
struct UsageFields {
    tokens_input: Option<u64>,
    tokens_output: Option<u64>,
    tokens_cache_read: Option<u64>,
    context_window: Option<u64>,
    cost_usd: Option<f64>,
    billing_mode: Option<String>,
}

/// Derives token, context, cost and billing fields from the active run.
///
/// Nothing is invented: tokens and cost are summed from the `cost` events of the run's
/// session (the run row only carries a cost once it finishes) and stay `None` while none
/// were recorded; cost only shows for `api` billing, and the context window comes from the
/// `model_context_window:<model>` kv entry when an operator set one.
fn run_usage_fields(deps: &Deps, store: &Store, run: &stackspirit_protocol::Run) -> Result<UsageFields, CoreError> {
    let mut fields = UsageFields::default();
    let Some(executor) = &run.executor else {
        return Ok(fields);
    };
    let mode = billing_mode(executor);
    let cost = live_cost(deps, store, run)?;
    let tokens = &cost.tokens;
    if tokens.input + tokens.output + tokens.cache_read > 0 {
        fields.tokens_input = Some(tokens.input);
        fields.tokens_output = Some(tokens.output);
        fields.tokens_cache_read = Some(tokens.cache_read);
    }
    if mode == Some("api") {
        fields.cost_usd = cost.usd;
    }
    fields.billing_mode = mode.map(str::to_owned);
    fields.context_window = store
        .kv_get(&format!("model_context_window:{}", executor.model))?
        .and_then(|value| value.trim().parse().ok());
    Ok(fields)
}

/// Sums the run's cost: the recorded run cost plus every `cost` event its session logged
/// for this run (or for no run) since it started.
fn live_cost(
    deps: &Deps,
    store: &Store,
    run: &stackspirit_protocol::Run,
) -> Result<stackspirit_protocol::Cost, CoreError> {
    let mut total = run.cost.clone();
    let Some(session_id) = &run.session_id else {
        return Ok(total);
    };
    let has_cost = store
        .event_rows(session_id, 0, u32::MAX)?
        .iter()
        .any(|row| row.event_type == stackspirit_protocol::EventType::Cost);
    if !has_cost {
        return Ok(total);
    }
    let reader = stackspirit_store::session_log::SessionLog::open_read(&deps.paths, session_id)?;
    for envelope in reader.read_all()? {
        if envelope.event_type != stackspirit_protocol::EventType::Cost || envelope.ts < run.started_at {
            continue;
        }
        if let Ok(stackspirit_protocol::EventBody::Cost(event)) = envelope.body()
            && event.run_id.as_ref().is_none_or(|id| *id == run.id)
        {
            total.add(&event.cost);
        }
    }
    Ok(total)
}

/// Classifies how an executor is billed: `subscription`, `api` or `free`.
///
/// `claude-code` runs on the user's claude.ai plan; free-tier models (`:free` / `-free`
/// suffix) are `free`; every other provider-backed harness is `api`. The built-in `stackspirit`
/// harness has no provider, so it has no billing mode.
pub(crate) fn billing_mode(executor: &stackspirit_protocol::Executor) -> Option<&'static str> {
    use stackspirit_protocol::HarnessKind;
    match executor.harness {
        HarnessKind::Stackspirit => None,
        HarnessKind::ClaudeCode => Some("subscription"),
        _ if executor.model.ends_with(":free") || executor.model.ends_with("-free") => Some("free"),
        _ => Some("api"),
    }
}

/// The executor a queued job will dispatch on: its override, else the first non-limited rung.
fn planned_executor(
    store: &Store,
    config: &stackspirit_protocol::StackspiritConfig,
    job: &Job,
    now: Timestamp,
) -> Result<Option<String>, CoreError> {
    if let Some(executor) = crate::loops::dispatch::job_executor_override(store, &job.id)? {
        return Ok(Some(executor.to_string()));
    }
    let Some(profile) = config.profiles.get(&job.profile) else {
        return Ok(None);
    };
    let limited: std::collections::HashMap<String, Option<Timestamp>> =
        crate::loops::limited_map(store, now)?.into_iter().collect();
    Ok(profile.pick(&limited, now).map(|(_, executor)| executor.to_string()))
}

/// Runs the dispatcher's own planner to learn why each queued job is held.
pub(super) fn queue_waits(
    deps: &Deps,
    store: &Store,
    config: &stackspirit_protocol::StackspiritConfig,
    jobs: &[Job],
    open_runs: &[stackspirit_protocol::Run],
    now: Timestamp,
) -> Result<BTreeMap<stackspirit_protocol::JobId, QueueWait>, CoreError> {
    use stackspirit_protocol::{WorkerKind, WorkerState};
    let edges = store.list_edges(jobs.first().map(|job| &job.project))?;
    let graph = stackspirit_graph::Graph::new(jobs.to_vec(), edges)?;
    let workers = store.list_workers(&deps.node)?;
    let idle = |kind: WorkerKind| {
        workers
            .iter()
            .filter(|worker| worker.kind == kind && worker.state == WorkerState::Idle)
            .count()
            .try_into()
            .unwrap_or(u32::MAX)
    };
    let mut provider_free: std::collections::HashMap<String, u32> =
        crate::capacity::reload::provider_free(config, open_runs)
            .into_iter()
            .collect();
    let limits = store.active_limits(now)?;
    for limit in &limits {
        if let (Some(cap), Some(cap_until)) = (limit.concurrency_cap, limit.cap_until)
            && cap_until > now
        {
            provider_free
                .entry(limit.provider.clone())
                .and_modify(|free| *free = (*free).min(cap));
        }
    }
    let mut overrides = std::collections::HashMap::new();
    for job in jobs.iter().filter(|job| job.state == JobState::Ready) {
        if let Some(executor) = crate::loops::dispatch::job_executor_override(store, &job.id)? {
            overrides.insert(job.id.clone(), executor);
        }
    }
    let caps = stackspirit_graph::DispatchCaps {
        free_workers: idle(WorkerKind::Worker),
        free_verifiers: idle(WorkerKind::Verifier),
        provider_free,
        limited: limits
            .into_iter()
            .map(|limit| (limit.provider, limit.resets_at))
            .collect(),
        profiles: config.profiles.clone().into_iter().collect(),
        now,
        overrides,
    };
    Ok(stackspirit_graph::wait_reasons(&graph, jobs, &caps))
}

/// Picks the card's typed wait reason: the planner's, else capacity admission from the note.
fn wait_for(
    redactor: &Redactor,
    job: &Job,
    waits: &BTreeMap<stackspirit_protocol::JobId, QueueWait>,
) -> Option<QueueWait> {
    if !matches!(job.state, JobState::Pending | JobState::Ready) {
        return None;
    }
    if let Some(wait) = waits.get(&job.id) {
        return Some(wait.clone());
    }
    let note = waiting_reason(redactor, job)?;
    Some(QueueWait {
        kind: QueueWaitKind::Capacity,
        with: Vec::new(),
        detail: Some(note.trim_start_matches("waiting:").trim().to_owned()),
    })
}

/// Builds the card for a project whose database could not be read.
///
/// One broken project must never stop the rest of the fleet, so the card is marked paused
/// with the error as its reason and every derived list stays empty. The registry weight is
/// kept as recorded, so the card still describes the right project.
pub(crate) fn broken_card(project: &ProjectEntry, error: &CoreError) -> ProjectSnapshot {
    ProjectSnapshot {
        name: project.name.clone(),
        path: project.path.clone(),
        state: ProjectState::Paused,
        weight: project.weight,
        paused_reason: format!("broken: {error}"),
        jobs_by_state: BTreeMap::new(),
        running: Vec::new(),
        blocked: Vec::new(),
        queue: Vec::new(),
        last_merge: None,
        gate_failures: Vec::new(),
        cost_today_usd: None,
    }
}

/// Returns the human label for a parked reason.
/// A `<parent>-(fix|verify)-<index>[-g<gen>][-r<retry>]` child job id, split into parts.
struct ChildId<'a> {
    parent: &'a str,
    kind: &'a str,
    /// Ordering key: generation, then index, then retry.
    rank: (u64, u64, u64),
}

/// Strips a trailing `-<prefix><digits>` suffix, returning the rest and the number.
fn strip_numbered<'a>(id: &'a str, prefix: &str) -> Option<(&'a str, u64)> {
    let (rest, digits) = id.rsplit_once('-')?;
    let digits = digits.strip_prefix(prefix)?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((rest, digits.parse().ok()?))
}

fn parse_child(id: &str) -> Option<ChildId<'_>> {
    let (rest, retry) = match strip_numbered(id, "r") {
        Some((rest, retry)) => (rest, retry),
        None => (id, 0),
    };
    let (rest, generation) = match strip_numbered(rest, "g") {
        Some((rest, generation)) => (rest, generation),
        None => (rest, 0),
    };
    let (rest, index) = strip_numbered(rest, "")?;
    let (parent, kind) = rest.rsplit_once('-')?;
    if parent.is_empty() || !matches!(kind, "fix" | "verify") {
        return None;
    }
    Some(ChildId {
        parent,
        kind,
        rank: (generation, index, retry),
    })
}

/// Ids of retired `-fix-N` / `-verify-N` children: their parent is no longer active, or a
/// newer sibling attempt exists for the same `(parent, kind)`. Parked children never retire.
/// Only the live attention list is filtered; the job rows themselves stay untouched.
fn retired_children<'a>(jobs: impl Iterator<Item = (&'a str, JobState)>) -> std::collections::BTreeSet<&'a str> {
    let jobs: Vec<(&str, JobState)> = jobs.collect();
    let active = |id: &str| {
        jobs.iter().any(|(job, state)| {
            *job == id
                && !matches!(
                    state,
                    JobState::Done | JobState::Replanned | JobState::Cancelled | JobState::Failed | JobState::Stalled
                )
        })
    };
    let mut latest: BTreeMap<(&str, &str), (u64, u64, u64)> = BTreeMap::new();
    for child in jobs.iter().filter_map(|(id, _)| parse_child(id)) {
        let top = latest.entry((child.parent, child.kind)).or_insert(child.rank);
        *top = (*top).max(child.rank);
    }
    jobs.iter()
        .filter(|(_, state)| *state != JobState::Parked)
        .filter_map(|(id, _)| {
            let child = parse_child(id)?;
            let superseded = latest
                .get(&(child.parent, child.kind))
                .is_some_and(|top| *top > child.rank);
            (superseded || !active(child.parent)).then_some(*id)
        })
        .collect()
}

/// True when a failed job already has a finished `<id>-decision` replacement job, so it is
/// dealt with even if its own state was never moved to `replanned`.
fn replaced_by_decision(job: &Job, jobs: &[Job]) -> bool {
    if job.state != JobState::Failed {
        return false;
    }
    let decision = format!("{}-decision", job.id);
    jobs.iter()
        .any(|other| other.id.as_str() == decision && matches!(other.state, JobState::Done | JobState::Replanned))
}

fn blocked_reason(job: &Job) -> String {
    let parked = match job.parked_reason {
        Some(stackspirit_protocol::ParkedReason::Credits) => "credits",
        Some(stackspirit_protocol::ParkedReason::Auth) => "auth",
        Some(stackspirit_protocol::ParkedReason::Question) => "question",
        Some(stackspirit_protocol::ParkedReason::ProviderBlocked) => "provider_blocked",
        Some(stackspirit_protocol::ParkedReason::Manual) => "manual",
        Some(stackspirit_protocol::ParkedReason::Exhausted) => "exhausted",
        None => "",
    };
    if !parked.is_empty() {
        return parked.to_owned();
    }
    match job.state {
        JobState::Failed => "failed".to_owned(),
        _ => "parked".to_owned(),
    }
}

/// Returns a job's admission/brake reason when its note carries one.
///
/// Admission writes the whole `waiting: RAM 1.2 GB short` line to `jobs.note`; the card
/// carries that line verbatim (redacted) so the orchestrator sees the same text.
fn waiting_reason(redactor: &Redactor, job: &Job) -> Option<String> {
    let reason = job.note.trim();
    if !reason.starts_with("waiting:") || reason == "waiting:" {
        return None;
    }
    Some(summarize(redactor, reason))
}

/// Reads the newest successful merge row for a project.
///
/// Merge refusal rows are recorded under the same ledger kind with `detail.failure` and no
/// commit; they are skipped so the card names a real merge, never a refused attempt.
fn last_merge(
    store: &Store,
    project: &ProjectName,
    jobs: &[Job],
    redactor: &Redactor,
) -> Result<Option<MergeCard>, CoreError> {
    let rows = store.ledger_since(&LedgerFilter {
        kind: Some(LedgerKind::Merge),
        ..LedgerFilter::default()
    })?;
    let entry = rows
        .into_iter()
        .filter(|entry| entry.project.as_ref() == Some(project))
        .filter(|entry| {
            let commit = entry
                .detail
                .get("main_after")
                .or_else(|| entry.detail.get("commit"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|value| !value.is_empty());
            entry.detail.get("failure").is_none() || commit
        })
        .max_by_key(|entry| entry.ts);
    let Some(entry) = entry else {
        return Ok(None);
    };
    let Some(job_id) = entry.job_id.clone() else {
        return Ok(None);
    };
    let commit = entry
        .detail
        .get("main_after")
        .or_else(|| entry.detail.get("commit"))
        .and_then(serde_json::Value::as_str)
        .map(|value| summarize(redactor, value))
        .unwrap_or_default();
    let branch = entry
        .detail
        .get("branch")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            jobs.iter()
                .find(|job| job.id == job_id)
                .and_then(|job| job.branch.clone())
        })
        .unwrap_or_default();
    Ok(Some(MergeCard {
        job: job_id,
        at: entry.ts,
        commit,
        branch,
    }))
}

/// Sums today's known cost rows for one project.
///
/// Rows whose amount is unknown are never counted as zero: when no row carries a known USD
/// amount, the card says `None`.
fn cost_today(store: &Store, project: &ProjectName, now: Timestamp) -> Result<Option<f64>, CoreError> {
    let rows = store.cost_totals(
        &CostQuery {
            since: Some(start_of_day(now)),
            project: Some(project.clone()),
            ..CostQuery::default()
        },
        CostGroup::Day,
    )?;
    let known: u64 = rows
        .iter()
        .map(|row| row.receipt_entries + row.price_table_entries)
        .sum();
    if known == 0 {
        return Ok(None);
    }
    Ok(Some(rows.iter().map(|row| row.usd).sum()))
}

/// Returns midnight UTC of `now`.
fn start_of_day(now: Timestamp) -> Timestamp {
    let secs = now.unix_secs();
    Timestamp::from_unix_secs(secs - secs.rem_euclid(86_400))
}

/// Redacts one title or question, keeping the full text.
///
/// The snapshot's 200-character cap applies to bodies and detail lines, not to titles.
fn full_title(redactor: &Redactor, text: &str) -> String {
    redactor.redact(text)
}

/// Redacts and truncates one free-text body or detail line to the snapshot's 200-character cap.
fn summarize(redactor: &Redactor, text: &str) -> String {
    redactor.redact(text).chars().take(200).collect()
}

/// Returns one readable line from a gate's evidence.
fn evidence_line(evidence: &Evidence) -> String {
    match evidence {
        Evidence::Report {
            missing_fields,
            problems,
            front_matter,
        } => {
            if !missing_fields.is_empty() {
                format!("missing fields: {}", missing_fields.join(", "))
            } else if !problems.is_empty() {
                problems.join("; ")
            } else if front_matter.is_some() {
                "front matter parsed".to_owned()
            } else {
                "report has no front matter".to_owned()
            }
        }
        Evidence::Cmd {
            command,
            exit_code,
            timed_out,
            tail,
            ..
        }
        | Evidence::Script {
            command,
            exit_code,
            timed_out,
            tail,
            ..
        } => {
            let outcome = if *timed_out {
                "timed out".to_owned()
            } else {
                format!("exit {exit_code:?}")
            };
            let last = tail.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("");
            format!("{command}: {outcome}; {last}")
        }
        Evidence::OwnsRespected { violations, changed } => {
            if violations.is_empty() {
                format!("{} file(s) inside owns", changed.len())
            } else {
                format!("outside owns: {}", violations.join(", "))
            }
        }
        Evidence::Pushed { remote, branch, .. } => format!("{remote} {branch} not found"),
        Evidence::Review { findings, verdict, .. } => {
            if findings.is_empty() {
                verdict
                    .as_ref()
                    .map(|verdict| format!("verdict {verdict:?}"))
                    .unwrap_or_else(|| "review failed".to_owned())
            } else {
                findings.join("; ")
            }
        }
        Evidence::Deploy {
            command,
            exit_code,
            probe,
            ..
        } => format!("{command}: exit {exit_code:?}; probe: {}", evidence_line(probe)),
        Evidence::SecretScan { files_scanned, hits } => {
            if hits.is_empty() {
                format!("{files_scanned} file(s) scanned")
            } else {
                hits.iter()
                    .map(|hit| format!("{}:{} {}", hit.path, hit.line, hit.rule))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
    }
}

/// Returns the stable snake_case name of a gate kind.
fn gate_kind_name(kind: GateKind) -> &'static str {
    match kind {
        GateKind::Report => "report",
        GateKind::Cmd => "cmd",
        GateKind::OwnsRespected => "owns_respected",
        GateKind::Pushed => "pushed",
        GateKind::Review => "review",
        GateKind::Script => "script",
        GateKind::Deploy => "deploy",
        GateKind::SecretScan => "secret_scan",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retired(jobs: &[(&str, JobState)]) -> Vec<String> {
        retired_children(jobs.iter().copied())
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn child_of_terminal_parent_is_retired() {
        for parent in [JobState::Done, JobState::Replanned, JobState::Cancelled] {
            let jobs = [
                ("ss-1", parent),
                ("ss-1-fix-1", JobState::Failed),
                ("ss-1-verify-0", JobState::Failed),
            ];
            assert_eq!(retired(&jobs), vec!["ss-1-fix-1", "ss-1-verify-0"], "{parent:?}");
        }
    }

    #[test]
    fn child_of_missing_parent_is_retired() {
        assert_eq!(retired(&[("ss-1-fix-1", JobState::Failed)]), vec!["ss-1-fix-1"]);
    }

    #[test]
    fn superseded_sibling_is_retired() {
        let jobs = [
            ("ss-1", JobState::Running),
            ("ss-1-verify-0", JobState::Failed),
            ("ss-1-verify-1", JobState::Failed),
        ];
        assert_eq!(retired(&jobs), vec!["ss-1-verify-0"]);
        let jobs = [
            ("ss-1", JobState::Running),
            ("ss-1-verify-3", JobState::Failed),
            ("ss-1-verify-0-g1", JobState::Failed),
            ("ss-1-verify-0-g1-r1", JobState::Failed),
        ];
        assert_eq!(retired(&jobs), vec!["ss-1-verify-0-g1", "ss-1-verify-3"]);
    }

    #[test]
    fn active_parent_without_newer_sibling_is_kept() {
        for parent in [JobState::Running, JobState::Ready, JobState::Parked] {
            let jobs = [("ss-1", parent), ("ss-1-fix-1", JobState::Failed)];
            assert!(retired(&jobs).is_empty(), "{parent:?}");
        }
    }

    #[test]
    fn parked_child_is_always_kept() {
        let jobs = [("ss-1", JobState::Done), ("ss-1-fix-1", JobState::Parked)];
        assert!(retired(&jobs).is_empty());
    }

    #[test]
    fn non_child_failed_job_is_kept() {
        let jobs = [
            ("ss-1", JobState::Failed),
            ("ss-2-fixture", JobState::Failed),
            ("fix-1", JobState::Failed),
        ];
        assert!(retired(&jobs).is_empty());
    }
}
