//! On-demand job history (`job ls --all`) and the safe history clean-up (`gc`).
//!
//! Both are explicit user actions and never run on connect or render. The views carry
//! no home-side paths: GC sample paths, job worktree/brief paths and path tokens in GC
//! errors are dropped at parse time. GC reports every class with eligible work (for
//! example closed sessions, run outputs, worktrees, caches, host samples and job
//! windows); production, truth, open work and secrets stay untouched.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::SpiritError;
use crate::wire::ProjectName;

/// Retention window the History tab uses for clean-up.
pub const HISTORY_GC_OLDER_THAN: &str = "1d";

/// Job states the History browser lists. Active and queued work stays in the live lanes.
const HISTORIC_STATES: [&str; 4] = ["done", "failed", "cancelled", "replanned"];

/// One historic job, as shown in the History browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryJobView {
    /// Job id.
    pub job_id: String,
    /// Owning project.
    pub project: String,
    /// Job title, empty when StackSpirit has none.
    pub title: String,
    /// Job kind (`build`, `fix`, `verify`, ...).
    pub kind: String,
    /// Job role.
    pub role: String,
    /// Terminal state (`done`, `failed`, `cancelled`, `replanned`).
    pub state: String,
    /// When the job row last changed, as StackSpirit printed it.
    pub updated_at: Option<String>,
}

/// Per-class totals of one GC pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcClassView {
    /// Lifecycle class (`closed_session`, `run_output`, `worktree`, `cache`, ...).
    pub class: String,
    /// Files in the class.
    pub files: u64,
    /// Bytes in the class.
    pub bytes: u64,
    /// Files an apply would remove now.
    pub eligible_files: u64,
    /// Bytes an apply would free now.
    pub eligible_bytes: u64,
}

/// A GC preview or the outcome of an applied GC, path-free.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReportView {
    /// True for a preview; nothing was deleted.
    pub dry_run: bool,
    /// Per-class totals; only classes with something to report are kept.
    pub classes: Vec<GcClassView>,
    /// Candidates protected because they belong to active work.
    pub refused: u64,
    /// Files deleted (zero on a preview).
    pub deleted_files: u64,
    /// Bytes freed (zero on a preview).
    pub freed_bytes: u64,
    /// Closed sessions compacted.
    pub compacted_sessions: u64,
    /// Total files an apply would remove now.
    pub eligible_files: u64,
    /// Total bytes an apply would free now.
    pub eligible_bytes: u64,
    /// Errors StackSpirit reported while applying, with home-side paths scrubbed.
    pub errors: Vec<String>,
}

/// Validates the project for a history call.
pub fn validate_history_project(project: &str) -> Result<(), SpiritError> {
    ProjectName::parse(project)
        .map(|_| ())
        .map_err(|_| SpiritError::invalid_input("project name", "must be a valid slug"))
}

/// Parses `stackspirit --project <p> --json job ls --all`, keeping historic jobs newest first.
pub fn parse_history_jobs(
    project: &str,
    stdout: &[u8],
) -> Result<Vec<HistoryJobView>, SpiritError> {
    let value: Value =
        serde_json::from_slice(stdout).map_err(|err| SpiritError::parse("job ls", err))?;
    let rows = value
        .as_array()
        .ok_or_else(|| SpiritError::parse("job ls", "expected a JSON array"))?;
    let text = |row: &Value, key: &str| -> String {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut jobs: Vec<HistoryJobView> = rows
        .iter()
        .filter_map(|row| {
            let state = text(row, "state");
            // StackSpirit prints `id`; older exports used `job_id`. Accept both so a server
            // one minor version behind still fills the History tab.
            let job_id = match text(row, "id") {
                id if id.is_empty() => text(row, "job_id"),
                id => id,
            };
            if job_id.is_empty() || !HISTORIC_STATES.contains(&state.as_str()) {
                return None;
            }
            // A project-scoped listing only ever contains that project's jobs.
            let row_project = text(row, "project");
            // `updated_at` is the normal column; fall back to the state change time so
            // an older row still sorts sensibly instead of reading as unknown.
            let updated_at = row
                .get("updated_at")
                .and_then(Value::as_str)
                .or_else(|| row.get("state_changed_at").and_then(Value::as_str))
                .map(str::to_owned);
            Some(HistoryJobView {
                job_id,
                project: if row_project.is_empty() {
                    project.to_owned()
                } else {
                    row_project
                },
                title: text(row, "title"),
                kind: text(row, "kind"),
                role: text(row, "role"),
                state,
                updated_at,
            })
        })
        .collect();
    // RFC 3339 timestamps in one zone sort lexicographically.
    jobs.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.job_id.cmp(&b.job_id))
    });
    Ok(jobs)
}

/// Replaces every absolute home-side path token (`/x/y`, `~/x`) in a GC error line.
fn scrub_error_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (token, tail) = rest.split_at(end);
        let core = token.trim_matches(|c: char| "\"'`()[]{}<>,;:.".contains(c));
        if core.starts_with('/') || core.starts_with("~/") || core == "~" {
            out.push_str(&token.replacen(core, "[remote-path]", 1));
        } else {
            out.push_str(token);
        }
        let ws = tail.len() - tail.trim_start().len();
        out.push_str(&tail[..ws]);
        rest = &tail[ws..];
    }
    out
}

/// Parses `stackspirit gc --json` output into a path-free report.
pub fn parse_gc_report(stdout: &[u8]) -> Result<GcReportView, SpiritError> {
    let value: Value =
        serde_json::from_slice(stdout).map_err(|err| SpiritError::parse("gc", err))?;
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0);
    let classes: Vec<GcClassView> = value
        .get("classes")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let class = row.get("class").and_then(Value::as_str)?;
                    let eligible_files = number(row, "eligible_files");
                    let eligible_bytes = number(row, "eligible_bytes");
                    // `gc --apply` can delete any class, so every class with eligible
                    // work is counted; classes with nothing to delete are not shown.
                    if eligible_files == 0 && eligible_bytes == 0 {
                        return None;
                    }
                    Some(GcClassView {
                        class: class.to_owned(),
                        files: number(row, "files"),
                        bytes: number(row, "bytes"),
                        eligible_files,
                        eligible_bytes,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(GcReportView {
        dry_run: value
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        refused: value
            .get("refused")
            .and_then(Value::as_array)
            .map_or(0, |rows| rows.len() as u64),
        deleted_files: number(&value, "deleted_files"),
        freed_bytes: number(&value, "freed_bytes"),
        compacted_sessions: number(&value, "compacted_sessions"),
        eligible_files: classes.iter().map(|c| c.eligible_files).sum(),
        eligible_bytes: classes.iter().map(|c| c.eligible_bytes).sum(),
        errors: value
            .get("errors")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(|line| scrub_error_paths(line).chars().take(300).collect())
                    .collect()
            })
            .unwrap_or_default(),
        classes,
    })
}
