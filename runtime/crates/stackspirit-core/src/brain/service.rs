//! The Brain facade: status, snapshot, recall, retain, reflect, install.

use serde::Serialize;

use super::hot::{HotFile, HotTier, HotUpdate, SNAPSHOT_HOT_BYTES, clip_bytes, read_hot, update_hot};
use super::local::{self, Match};
use super::sidecar::{HindsightState, Sidecar, strip_ansi};
use super::{BrainScope, scope_dir};
use crate::deps::Deps;
use crate::error::CoreError;
use crate::session::bridge::scrub_text;
use crate::vault::redact_text;

/// Most recall hits one call returns.
pub const MAX_RECALL_LIMIT: usize = 50;

/// Recall hits when the caller does not choose.
pub const DEFAULT_RECALL_LIMIT: usize = 8;

/// Longest text of one `retain`.
pub const RETAIN_MAX_CHARS: usize = 16_000;

/// Characters of the mental model placed in the snapshot.
const MENTAL_MODEL_SNAPSHOT_BYTES: usize = 1_800;

/// What one retained item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetainKind {
    /// A free-form note.
    Note,
    /// A locked decision.
    Decision,
    /// A stable fact.
    Fact,
    /// A completed job's report.
    JobReport,
    /// Turns folded by a compaction.
    Compaction,
}

impl RetainKind {
    /// Stable name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Decision => "decision",
            Self::Fact => "fact",
            Self::JobReport => "job_report",
            Self::Compaction => "compaction",
        }
    }

    /// Parses a caller-supplied kind (`note`, `decision`, `fact`).
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text.trim().to_ascii_lowercase().as_str() {
            "note" => Ok(Self::Note),
            "decision" => Ok(Self::Decision),
            "fact" => Ok(Self::Fact),
            other => Err(CoreError::Invalid(format!(
                "unknown kind `{other}`: use note, decision or fact"
            ))),
        }
    }
}

/// One recall hit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecallHit {
    /// `hindsight` or `local` (the fail-open index).
    pub source: String,
    /// Hit kind (`memory`, `decision`, `hot`, ...).
    pub kind: String,
    /// Redacted text.
    pub text: String,
    /// Score when known.
    pub score: Option<f64>,
}

/// The result of `recall`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecallResult {
    /// Scope searched.
    pub scope: String,
    /// The query.
    pub query: String,
    /// True when Hindsight answered; false means the fail-open local index did.
    pub hindsight: bool,
    /// Hits, Hindsight first, then local matches.
    pub hits: Vec<RecallHit>,
    /// The cached mental model, clipped.
    pub mental_model: Option<String>,
}

/// The result of `retain`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetainOutcome {
    /// Scope written.
    pub scope: String,
    /// Retained entry id.
    pub id: String,
    /// True when Hindsight also accepted it.
    pub hindsight: bool,
    /// Why Hindsight did not accept it, when it did not.
    pub fallback_reason: Option<String>,
}

/// The compact Brain Snapshot placed in `session_context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrainSnapshot {
    /// Scope.
    pub scope: String,
    /// True when a reflect has cached a standing mental model locally.
    pub mental_model_cached: bool,
    /// Cached standing mental model (last reflect), clipped.
    pub mental_model: Option<String>,
    /// `MEMORY.md` summary, clipped.
    pub memory: String,
    /// `DECISIONS.md` summary, clipped.
    pub decisions: String,
}

/// Removes ANSI escapes from multi-line text but keeps its line structure.
fn strip_ansi_keep_lines(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut out = String::new();
            let mut chars = line.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\u{1b}' {
                    if chars.peek() == Some(&'[') {
                        chars.next();
                        for n in chars.by_ref() {
                            if ('@'..='~').contains(&n) {
                                break;
                            }
                        }
                    }
                } else {
                    out.push(c);
                }
            }
            out.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A brain scope bound to a home.
pub struct Brain<'a> {
    deps: &'a Deps,
    scope: BrainScope,
}

impl<'a> Brain<'a> {
    /// Opens the brain of `scope`.
    pub fn new(deps: &'a Deps, scope: BrainScope) -> Self {
        Self { deps, scope }
    }

    /// The scope.
    pub fn scope(&self) -> &BrainScope {
        &self.scope
    }

    fn clean(&self, text: &str) -> String {
        scrub_text(&redact_text(self.deps, text))
    }

    pub(super) fn clean_text(&self, text: &str) -> String {
        self.clean(text)
    }

    /// The bound deps (for sibling CLI helpers).
    pub fn deps_ref(&self) -> &'a Deps {
        self.deps
    }

    pub(super) fn deps(&self) -> &'a Deps {
        self.deps
    }

    /// Sidecar state.
    pub fn hindsight(&self) -> HindsightState {
        Sidecar::new(self.deps).state()
    }

    /// `brain status`.
    pub fn status(&self) -> Result<serde_json::Value, CoreError> {
        let hot = read_hot(self.deps, &self.scope)?;
        let entries = local::read_all(self.deps, &self.scope)?;
        let state = self.hindsight();
        Ok(serde_json::json!({
            "scope": self.scope.as_str(),
            "root": scope_dir(&self.deps.paths, &self.scope).display().to_string(),
            "hindsight": state,
            "mode": if state.is_installed() { "hindsight" } else { "fail_open_local" },
            "bank": self.scope.bank(),
            "hot_tier": {"memory_bytes": hot.memory.len(), "decisions_bytes": hot.decisions.len()},
            "retained_entries": entries.len(),
            "unsynced_entries": entries.iter().filter(|entry| !entry.synced).count(),
        }))
    }

    /// The cached mental model, when a reflect has produced one.
    pub fn mental_model(&self) -> Option<String> {
        std::fs::read_to_string(local::mental_model_path(self.deps, &self.scope))
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    }

    /// The compact snapshot for `session_context`; reads only local files (no sidecar call).
    pub fn snapshot(&self) -> Result<BrainSnapshot, CoreError> {
        let HotTier { memory, decisions } = read_hot(self.deps, &self.scope)?;
        let mental = self.mental_model();
        let safe = |text: &str, max: usize| self.clean(&clip_bytes(text.trim(), max));
        Ok(BrainSnapshot {
            scope: self.scope.to_string(),
            mental_model_cached: mental.is_some(),
            mental_model: mental.map(|text| safe(&text, MENTAL_MODEL_SNAPSHOT_BYTES)),
            memory: safe(&memory, SNAPSHOT_HOT_BYTES),
            decisions: safe(&decisions, SNAPSHOT_HOT_BYTES),
        })
    }

    /// `brain recall`: Hindsight when installed, always topped up by the local index.
    pub fn recall(&self, query: &str, limit: Option<usize>) -> Result<RecallResult, CoreError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(CoreError::Invalid("recall needs a non-empty query".to_owned()));
        }
        let limit = limit.unwrap_or(DEFAULT_RECALL_LIMIT).clamp(1, MAX_RECALL_LIMIT);
        let query = self.clean(query);
        let mut hits = Vec::new();
        let mut hindsight = false;
        let sidecar = Sidecar::new(self.deps);
        if sidecar.ready().is_ok()
            && let Ok(lines) = sidecar.recall(&self.scope, &query, limit)
        {
            hindsight = true;
            hits.extend(lines.into_iter().map(|line| RecallHit {
                source: "hindsight".to_owned(),
                kind: "memory".to_owned(),
                text: self.clean(&clip_bytes(&line, 800)),
                score: None,
            }));
        }
        for Match {
            origin,
            kind,
            text,
            score,
            ..
        } in local::search(self.deps, &self.scope, &query, limit)?
        {
            hits.push(RecallHit {
                source: "local".to_owned(),
                kind: if kind == "hot" { origin } else { kind },
                text: self.clean(&text),
                score: Some(score),
            });
        }
        hits.truncate(limit);
        Ok(RecallResult {
            scope: self.scope.to_string(),
            query,
            hindsight,
            hits,
            mental_model: self
                .mental_model()
                .map(|text| self.clean(&clip_bytes(&text, MENTAL_MODEL_SNAPSHOT_BYTES))),
        })
    }

    /// `brain retain`: redacts, persists locally (durable) and forwards to Hindsight (fail-open).
    pub fn retain(&self, content: &str, kind: RetainKind, source: &str) -> Result<RetainOutcome, CoreError> {
        let text = self.clean(content.trim());
        if text.trim().is_empty() {
            return Err(CoreError::Invalid("retain needs non-empty content".to_owned()));
        }
        if text.chars().count() > RETAIN_MAX_CHARS {
            return Err(CoreError::Invalid(format!(
                "retain content is over {RETAIN_MAX_CHARS} characters"
            )));
        }
        let sidecar = Sidecar::new(self.deps);
        let tagged = format!("[{}] {text}", kind.as_str());
        let (synced, reason) = match sidecar.ready() {
            Ok(()) => match sidecar.retain(&self.scope, &tagged) {
                Ok(()) => (true, None),
                Err(error) => (false, Some(error.0)),
            },
            Err(error) => (false, Some(error.0)),
        };
        let entry = local::append(self.deps, &self.scope, kind.as_str(), source, &text, synced)?;
        // Decisions and facts also land in the hot tier so every surface sees them next turn.
        let hot = match kind {
            RetainKind::Decision => Some(HotFile::Decisions),
            RetainKind::Fact => Some(HotFile::Memory),
            _ => None,
        };
        if let Some(file) = hot {
            let line = clip_bytes(text.lines().next().unwrap_or("").trim(), 300);
            update_hot(self.deps, &self.scope, file, &HotUpdate::Append(line))?;
        }
        Ok(RetainOutcome {
            scope: self.scope.to_string(),
            id: entry.id,
            hindsight: synced,
            fallback_reason: reason,
        })
    }

    /// `brain reflect`: refreshes the cached mental model (Hindsight, else a local digest).
    pub fn reflect(&self) -> Result<serde_json::Value, CoreError> {
        let sidecar = Sidecar::new(self.deps);
        let mut via = "local";
        let mut model = None;
        let mut reason = None;
        match sidecar.ready() {
            Ok(()) => match sidecar.reflect(&self.scope) {
                Ok(text) if !strip_ansi(&text).is_empty() => {
                    via = "hindsight";
                    model = Some(self.clean(strip_ansi_keep_lines(&text).trim()));
                }
                Ok(_) => reason = Some("hindsight returned an empty mental model".to_owned()),
                Err(error) => reason = Some(error.0),
            },
            Err(error) => reason = Some(error.0),
        }
        let model = match model {
            Some(model) => model,
            None => self.local_digest()?,
        };
        let model = clip_bytes(&model, 6_000);
        super::hot::write_atomic(&local::mental_model_path(self.deps, &self.scope), &format!("{model}\n"))?;
        Ok(serde_json::json!({
            "scope": self.scope.as_str(),
            "via": via,
            "fallback_reason": reason,
            "mental_model_bytes": model.len(),
        }))
    }

    /// Deterministic, structured mental model from the hot tier and the newest retained entries.
    fn local_digest(&self) -> Result<String, CoreError> {
        let mut out = format!("# Mental model ({}) — local digest\n", self.scope);
        let hot = read_hot(self.deps, &self.scope)?;
        let bullets = |body: &str, max: usize| -> Vec<String> {
            body.lines()
                .filter_map(|l| l.trim().strip_prefix("- "))
                .rev()
                .take(max)
                .map(|l| format!("- {}\n", clip_bytes(l.trim(), 240)))
                .collect()
        };
        out.push_str("\n## Stable facts\n");
        out.extend(bullets(&hot.memory, 10));
        out.push_str("\n## Locked decisions\n");
        out.extend(bullets(&hot.decisions, 10));
        out.push_str("\n## Recent activity\n");
        let entries = local::read_all(self.deps, &self.scope)?;
        for entry in entries.iter().rev().take(10).rev() {
            out.push_str(&format!(
                "- [{}] {}\n",
                entry.kind,
                clip_bytes(&entry.text.split_whitespace().collect::<Vec<_>>().join(" "), 240)
            ));
        }
        Ok(self.clean(&out))
    }

    /// `brain install`.
    pub fn install(&self) -> Result<HindsightState, CoreError> {
        Sidecar::new(self.deps)
            .install()
            .map_err(|error| CoreError::Command(error.0))
    }
}
