//! Automatic extraction of durable `decision` and `fact` entries from session text.
//!
//! Used on `session_compact` (the folded turns) and available to `session_handoff` (the capsule
//! summary). Extraction is deterministic and conservative: only explicit markers count
//! (`Decision:`, `Decided:`, `Fact:`, or bullets under a `Decisions` / `Facts` heading). Every
//! candidate is secret-redacted by [`Brain::retain`] and deduplicated against what the scope
//! already retained, so re-running a handoff or compaction never duplicates entries.

use std::collections::HashSet;

use super::local;
use super::service::{Brain, RetainKind};
use crate::error::CoreError;

/// Most entries one extraction pass retains.
pub const MAX_EXTRACTED: usize = 12;

/// Shortest and longest candidate (characters) worth keeping.
const MIN_CHARS: usize = 12;
const MAX_CHARS: usize = 400;

/// One extracted candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// `Decision` or `Fact`.
    pub kind: RetainKind,
    /// The statement, trimmed.
    pub text: String,
}

fn strip_marker<'a>(line: &'a str, markers: &[&str]) -> Option<&'a str> {
    let lower = line.to_ascii_lowercase();
    markers.iter().find_map(|marker| {
        lower
            .strip_prefix(marker)
            .map(|_| line[marker.len()..].trim_start_matches([':', '-', ' ']).trim())
    })
}

/// Extracts candidates from free text.
pub fn extract_candidates(text: &str) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut section: Option<RetainKind> = None;
    for raw in text.lines() {
        // Turn lines look like `#12 assistant: Decision: ...`; drop the prefix.
        let mut line = raw.trim();
        if line.starts_with('#')
            && let Some((head, rest)) = line.split_once(": ")
            && head.contains(char::is_whitespace)
            && head[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            line = rest.trim();
        }
        let bullet = line.trim_start_matches(['-', '*', '•']).trim();
        let is_bullet = bullet.len() != line.len();
        let heading = line
            .trim_start_matches('#')
            .trim()
            .trim_end_matches(':')
            .to_ascii_lowercase();
        if line.starts_with('#') || (!is_bullet && line.ends_with(':') && line.len() < 40) {
            section = match heading.as_str() {
                "decisions" | "decisions made" | "locked decisions" => Some(RetainKind::Decision),
                "facts" | "stable facts" | "key facts" => Some(RetainKind::Fact),
                _ => None,
            };
            continue;
        }
        let candidate = if let Some(rest) = strip_marker(bullet, &["decision:", "decided:", "we decided", "decision -"])
        {
            Some((RetainKind::Decision, rest))
        } else if let Some(rest) = strip_marker(bullet, &["fact:", "durable fact:"]) {
            Some((RetainKind::Fact, rest))
        } else if is_bullet {
            section.map(|kind| (kind, bullet))
        } else {
            None
        };
        if let Some((kind, body)) = candidate {
            let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
            let len = body.chars().count();
            if (MIN_CHARS..=MAX_CHARS).contains(&len) {
                out.push(Candidate { kind, text: body });
            }
        }
    }
    out
}

/// Case/space/punctuation-insensitive key used to detect duplicates.
pub fn dedup_key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// What one extraction pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct ExtractOutcome {
    /// Entries newly retained.
    pub retained: usize,
    /// Candidates skipped because the scope already had them.
    pub duplicates: usize,
}

impl Brain<'_> {
    /// Extracts durable decisions/facts from `text` and retains the new ones (`source` names the
    /// trigger: `pre_compact`, `session_handoff`). Idempotent.
    pub fn auto_extract(&self, text: &str, source: &str) -> Result<ExtractOutcome, CoreError> {
        let mut seen: HashSet<String> = local::read_all(self.deps(), self.scope())?
            .iter()
            .filter(|entry| entry.kind == "decision" || entry.kind == "fact")
            .map(|entry| dedup_key(&entry.text))
            .collect();
        let mut outcome = ExtractOutcome::default();
        for candidate in extract_candidates(text) {
            if outcome.retained >= MAX_EXTRACTED {
                break;
            }
            // Dedup on the redacted text, which is what is stored.
            let cleaned = self.clean_text(&candidate.text);
            if !seen.insert(dedup_key(&cleaned)) {
                outcome.duplicates += 1;
                continue;
            }
            self.retain(&cleaned, candidate.kind, source)?;
            outcome.retained += 1;
        }
        Ok(outcome)
    }
}
