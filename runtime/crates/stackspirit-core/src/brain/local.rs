//! The local fail-open store: `retained.jsonl` with a lexical (BM25-style) index.
//!
//! When the Hindsight sidecar is absent, `recall` still answers from the retained log and the
//! hot-tier files, and `retain` still persists. Nothing here needs a daemon or a database.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::hot::{HotFile, read_hot};
use super::{BrainScope, io_error, scope_dir};
use crate::deps::Deps;
use crate::error::CoreError;

/// Longest text of one retained entry.
pub const ENTRY_MAX_CHARS: usize = 16_000;

/// One retained memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique id (`ulid`).
    pub id: String,
    /// RFC 3339 retention time.
    pub at: String,
    /// `note`, `decision`, `fact`, `job_report` or `compaction`.
    pub kind: String,
    /// Where it came from (`mcp`, `cli`, `pre_compact`, `job_completed`).
    pub source: String,
    /// Redacted text.
    pub text: String,
    /// True when the Hindsight sidecar also accepted it.
    #[serde(default)]
    pub synced: bool,
}

/// One lexical match.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Match {
    /// `retained` or the hot-tier file name.
    pub origin: String,
    /// Entry id, or empty for a hot-tier line.
    pub id: String,
    /// Entry kind, or `hot`.
    pub kind: String,
    /// Matching text, clipped.
    pub text: String,
    /// Relevance score (higher is better).
    pub score: f64,
}

/// Path of the retained log.
pub fn log_path(deps: &Deps, scope: &BrainScope) -> PathBuf {
    scope_dir(&deps.paths, scope).join("retained.jsonl")
}

/// Path of the cached mental model.
pub fn mental_model_path(deps: &Deps, scope: &BrainScope) -> PathBuf {
    scope_dir(&deps.paths, scope).join("MENTAL_MODEL.md")
}

/// Appends one entry (text must already be redacted).
pub fn append(
    deps: &Deps,
    scope: &BrainScope,
    kind: &str,
    source: &str,
    text: &str,
    synced: bool,
) -> Result<Entry, CoreError> {
    let path = log_path(deps, scope);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    }
    let entry = Entry {
        id: ulid::Ulid::generate().to_string(),
        at: deps.clock.now().as_rfc3339(),
        kind: kind.to_owned(),
        source: source.to_owned(),
        text: text.chars().take(ENTRY_MAX_CHARS).collect(),
        synced,
    };
    let mut line = serde_json::to_string(&entry).map_err(|error| CoreError::Invalid(error.to_string()))?;
    line.push('\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| io_error(&path, error))?;
    file.write_all(line.as_bytes())
        .map_err(|error| io_error(&path, error))?;
    Ok(entry)
}

/// Reads every entry, oldest first; a malformed line is skipped.
pub fn read_all(deps: &Deps, scope: &BrainScope) -> Result<Vec<Entry>, CoreError> {
    let path = log_path(deps, scope);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error(&path, error)),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 1)
        .map(str::to_lowercase)
        .collect()
}

/// Searches the retained log and the hot tier with BM25 scoring.
pub fn search(deps: &Deps, scope: &BrainScope, query: &str, limit: usize) -> Result<Vec<Match>, CoreError> {
    let query_terms = tokens(query);
    if query_terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let mut docs: Vec<Match> = read_all(deps, scope)?
        .into_iter()
        .map(|entry| Match {
            origin: "retained".to_owned(),
            id: entry.id,
            kind: entry.kind,
            text: entry.text,
            score: 0.0,
        })
        .collect();
    let hot = read_hot(deps, scope)?;
    for (file, body) in [(HotFile::Memory, hot.memory), (HotFile::Decisions, hot.decisions)] {
        for line in body.lines().filter(|line| line.starts_with("- ")) {
            docs.push(Match {
                origin: file.file_name().to_owned(),
                id: String::new(),
                kind: "hot".to_owned(),
                text: line.trim_start_matches("- ").to_owned(),
                score: 0.0,
            });
        }
    }
    let doc_tokens: Vec<Vec<String>> = docs.iter().map(|doc| tokens(&doc.text)).collect();
    let count = docs.len() as f64;
    let avg_len = (doc_tokens.iter().map(Vec::len).sum::<usize>() as f64 / count.max(1.0)).max(1.0);
    let mut document_frequency: HashMap<&str, usize> = HashMap::new();
    for term in &query_terms {
        let df = doc_tokens.iter().filter(|doc| doc.contains(term)).count();
        document_frequency.insert(term.as_str(), df);
    }
    for (doc, words) in docs.iter_mut().zip(&doc_tokens) {
        let mut score = 0.0;
        for term in &query_terms {
            let tf = words.iter().filter(|word| *word == term).count() as f64;
            if tf == 0.0 {
                continue;
            }
            let df = document_frequency.get(term.as_str()).copied().unwrap_or(0) as f64;
            let idf = ((count - df + 0.5) / (df + 0.5) + 1.0).ln();
            score += idf * (tf * 2.2) / (tf + 1.2 * (0.25 + 0.75 * words.len() as f64 / avg_len));
        }
        doc.score = score;
    }
    docs.retain(|doc| doc.score > 0.0);
    docs.sort_by(|a, b| b.score.total_cmp(&a.score));
    docs.truncate(limit);
    for doc in &mut docs {
        doc.text = super::hot::clip_bytes(&doc.text, 600);
    }
    Ok(docs)
}
