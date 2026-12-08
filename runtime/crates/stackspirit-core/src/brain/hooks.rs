//! Automatic lifecycle capture: `PreCompact` and `JobCompleted`.
//!
//! Both hooks are fail-open: a Hindsight outage degrades to the local retained log and never
//! blocks compaction or a job transition.

use std::path::Path;

use stackspirit_protocol::{Job, ProjectName};

use super::BrainScope;
use super::hot::clip_bytes;
use super::service::{Brain, RetainKind};
use crate::deps::Deps;
use crate::error::CoreError;
use crate::session::compaction::{PreCompactEvent, PreCompactHook};

/// Characters of folded turn text sent to one `Retain`.
const PRE_COMPACT_MAX_CHARS: usize = 12_000;

/// Characters of a job report body retained.
const REPORT_MAX_CHARS: usize = 6_000;

/// Maps an optional project to its brain scope (`global` when the session has no project).
pub fn scope_of_project(project: Option<&ProjectName>) -> BrainScope {
    project
        .and_then(|name| BrainScope::parse(name.as_str()).ok())
        .unwrap_or_else(BrainScope::global)
}

/// The `PreCompact` hook: retains the (already redacted) folded turns into the Brain.
pub struct BrainPreCompact<'a> {
    deps: &'a Deps,
    scopes: Vec<BrainScope>,
}

/// Builds the hook for a session of `project`: the project brain plus the global brain.
pub fn pre_compact_hook<'a>(deps: &'a Deps, project: Option<&ProjectName>) -> BrainPreCompact<'a> {
    let scope = scope_of_project(project);
    let mut scopes = vec![scope.clone()];
    if !scope.is_global() {
        scopes.push(BrainScope::global());
    }
    BrainPreCompact { deps, scopes }
}

impl PreCompactHook for BrainPreCompact<'_> {
    fn pre_compact(&self, event: &PreCompactEvent) -> Result<(), CoreError> {
        let mut text = format!(
            "Session {} turns #{}-#{} folded by compaction:\n",
            event.session, event.folded_from_seq, event.folded_through_seq
        );
        for turn in &event.turns {
            if turn.text.trim().is_empty() {
                continue;
            }
            text.push_str(&format!("#{} {}: {}\n", turn.seq, turn.role, turn.text.trim()));
        }
        let text = clip_bytes(&text, PRE_COMPACT_MAX_CHARS);
        for scope in &self.scopes {
            // The local append is durable; only its failure aborts compaction.
            let brain = Brain::new(self.deps, scope.clone());
            brain.retain(&text, RetainKind::Compaction, "pre_compact")?;
            // Durable decisions/facts are extracted automatically; a failure here never blocks
            // the compaction (the raw fold above is already durable).
            if let Err(error) = brain.auto_extract(&text, "pre_compact") {
                self.deps.log.log(
                    stackspirit_protocol::Level::Error,
                    "brain",
                    &format!("auto-extract on compaction failed: {error}"),
                );
            }
        }
        Ok(())
    }
}

/// Extracts durable decisions/facts from a handoff capsule `summary` into the session's project
/// brain (and the global brain). Fail-open and idempotent; returns the entries newly retained.
pub fn handoff_extract(deps: &Deps, project: Option<&ProjectName>, summary: &str) -> usize {
    let scope = scope_of_project(project);
    let mut scopes = vec![scope.clone()];
    if !scope.is_global() {
        scopes.push(BrainScope::global());
    }
    let mut retained = 0;
    for scope in scopes {
        match Brain::new(deps, scope).auto_extract(summary, "session_handoff") {
            Ok(outcome) => retained += outcome.retained,
            Err(error) => deps.log.log(
                stackspirit_protocol::Level::Error,
                "brain",
                &format!("auto-extract on handoff failed: {error}"),
            ),
        }
    }
    retained
}

/// The `JobCompleted` hook: ingests the job's `report.md` summary (`Retain` + async `Reflect`).
///
/// Returns the reflect thread when one was started so a caller (or test) can join it. Never
/// fails: errors are logged and the job transition proceeds.
pub fn job_completed(deps: &Deps, job: &Job, roots: &[&Path]) -> Option<std::thread::JoinHandle<()>> {
    let summary = match report_summary(job, roots) {
        Some(summary) => summary,
        None => format!("Job {} ({}) completed; no report.md was readable.", job.id, job.title),
    };
    let text = format!("Job {} completed — {}\n{}", job.id, job.title, summary);
    let mut scopes = vec![scope_of_project(Some(&job.project))];
    if !scopes[0].is_global() {
        scopes.push(BrainScope::global());
    }
    let mut reflect_scopes = Vec::new();
    for scope in scopes {
        match Brain::new(deps, scope.clone()).retain(&text, RetainKind::JobReport, "job_completed") {
            Ok(outcome) => {
                if outcome.hindsight {
                    reflect_scopes.push(scope);
                }
            }
            Err(error) => deps.log.log(
                stackspirit_protocol::Level::Error,
                "brain",
                &format!("cannot retain job {}: {error}", job.id),
            ),
        }
    }
    if reflect_scopes.is_empty() {
        return None;
    }
    let deps = deps.clone();
    Some(std::thread::spawn(move || {
        for scope in reflect_scopes {
            if let Err(error) = Brain::new(&deps, scope).reflect() {
                deps.log.log(
                    stackspirit_protocol::Level::Error,
                    "brain",
                    &format!("reflect failed: {error}"),
                );
            }
        }
    }))
}

/// Reads the report and returns a bounded summary: key front-matter fields plus the body.
fn report_summary(job: &Job, roots: &[&Path]) -> Option<String> {
    let path = std::path::PathBuf::from(&job.report);
    let candidates = if path.is_absolute() {
        vec![path]
    } else {
        roots.iter().map(|root| root.join(&path)).collect()
    };
    let raw = candidates.iter().find_map(|path| std::fs::read_to_string(path).ok())?;
    let (front, body) = split_front_matter(&raw);
    let mut out = String::new();
    for line in front.lines() {
        let key = line.split(':').next().unwrap_or("").trim();
        if matches!(key, "job" | "status" | "branch" | "commits" | "tests") {
            out.push_str(line.trim());
            out.push('\n');
        }
    }
    out.push_str(&clip_bytes(body.trim(), REPORT_MAX_CHARS));
    Some(out)
}

fn split_front_matter(raw: &str) -> (&str, &str) {
    let Some(rest) = raw.strip_prefix("---\n") else {
        return ("", raw);
    };
    match rest.find("\n---") {
        Some(end) => {
            let after = &rest[end + 4..];
            (&rest[..end], after.strip_prefix('\n').unwrap_or(after))
        }
        None => ("", raw),
    }
}

/// The Brain Snapshot block for `session_context` / `session_resume`.
///
/// Reads only local files (no sidecar call), so it is cheap and cache-stable. The project
/// snapshot comes first; a project session also carries the global one. `null` when the
/// brain is unreadable: a broken brain never breaks a session read.
pub fn session_brain_value(deps: &Deps, project: Option<&ProjectName>) -> serde_json::Value {
    let scope = scope_of_project(project);
    let Ok(own) = Brain::new(deps, scope.clone()).snapshot() else {
        return serde_json::Value::Null;
    };
    let mut value = serde_json::to_value(&own).unwrap_or(serde_json::Value::Null);
    if !scope.is_global()
        && let Ok(global) = Brain::new(deps, BrainScope::global()).snapshot()
    {
        value["global"] = serde_json::to_value(&global).unwrap_or(serde_json::Value::Null);
    }
    value
}
