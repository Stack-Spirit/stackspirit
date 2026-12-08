//! The Hermes-style hot tier: `MEMORY.md` and `DECISIONS.md`.
//!
//! Both files stay concise (about 1-2K tokens, [`HOT_MAX_BYTES`]) so the Brain Snapshot injected
//! into `session_context` is stable and prompt-cache friendly. An update that would overflow
//! the cap drops the oldest bullet lines; headings and the newest lines survive.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{BrainScope, io_error, scope_dir};
use crate::deps::Deps;
use crate::error::CoreError;
use crate::session::bridge::scrub_text;
use crate::vault::redact_text;

/// Byte cap of one hot-tier file (about 1.5K tokens).
pub const HOT_MAX_BYTES: usize = 6_000;

/// Bytes of each hot-tier file placed in the snapshot.
pub const SNAPSHOT_HOT_BYTES: usize = 1_800;

/// One hot-tier file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HotFile {
    /// `MEMORY.md`: stable project or system truth.
    Memory,
    /// `DECISIONS.md`: locked architectural choices.
    Decisions,
}

impl HotFile {
    /// The file name inside the scope directory.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Memory => "MEMORY.md",
            Self::Decisions => "DECISIONS.md",
        }
    }

    fn heading(self, scope: &BrainScope) -> String {
        match self {
            Self::Memory => format!("# MEMORY ({scope})\n"),
            Self::Decisions => format!("# DECISIONS ({scope})\n"),
        }
    }

    /// Parses `memory` or `decisions` (also the file names).
    pub fn parse(text: &str) -> Result<Self, CoreError> {
        match text.trim().to_ascii_lowercase().trim_end_matches(".md") {
            "memory" => Ok(Self::Memory),
            "decisions" | "decision" => Ok(Self::Decisions),
            other => Err(CoreError::Invalid(format!(
                "unknown hot-tier file `{other}`: use memory or decisions"
            ))),
        }
    }
}

/// How an update changes a hot-tier file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotUpdate {
    /// Appends one bullet.
    Append(String),
    /// Replaces the whole file body.
    Replace(String),
}

/// The two hot-tier files of one scope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HotTier {
    /// `MEMORY.md` content (empty when missing).
    pub memory: String,
    /// `DECISIONS.md` content (empty when missing).
    pub decisions: String,
}

/// Path of one hot-tier file.
pub fn hot_path(deps: &Deps, scope: &BrainScope, file: HotFile) -> PathBuf {
    scope_dir(&deps.paths, scope).join(file.file_name())
}

fn read_or_empty(path: &Path) -> Result<String, CoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(io_error(path, error)),
    }
}

/// Reads both hot-tier files (a missing file is empty).
pub fn read_hot(deps: &Deps, scope: &BrainScope) -> Result<HotTier, CoreError> {
    Ok(HotTier {
        memory: read_or_empty(&hot_path(deps, scope, HotFile::Memory))?,
        decisions: read_or_empty(&hot_path(deps, scope, HotFile::Decisions))?,
    })
}

/// Applies `update` to a hot-tier file; the text is vault-redacted and token-scrubbed first.
///
/// Returns the new file content.
pub fn update_hot(deps: &Deps, scope: &BrainScope, file: HotFile, update: &HotUpdate) -> Result<String, CoreError> {
    let path = hot_path(deps, scope, file);
    let current = read_or_empty(&path)?;
    let next = match update {
        HotUpdate::Append(line) => {
            let clean = sanitize_line(deps, line);
            if clean.is_empty() {
                return Err(CoreError::Invalid("hot-tier text is empty".to_owned()));
            }
            let mut body = if current.trim().is_empty() {
                file.heading(scope)
            } else {
                current.trim_end().to_owned() + "\n"
            };
            // Re-appending an existing bullet is a no-op, so retries stay idempotent.
            let bullet = format!("- {clean}");
            if body.lines().any(|line| line == bullet) {
                return Ok(current);
            }
            body.push_str(&bullet);
            body.push('\n');
            body
        }
        HotUpdate::Replace(text) => {
            let clean = scrub_text(&redact_text(deps, text));
            if clean.trim().is_empty() {
                file.heading(scope)
            } else if clean.trim_start().starts_with('#') {
                clean.trim_end().to_owned() + "\n"
            } else {
                format!("{}{}\n", file.heading(scope), clean.trim_end())
            }
        }
    };
    let next = enforce_cap(&next);
    write_atomic(&path, &next)?;
    Ok(next)
}

fn sanitize_line(deps: &Deps, text: &str) -> String {
    let flat = scrub_text(&redact_text(deps, text))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    flat.trim_start_matches(['-', '*', ' ']).to_owned()
}

/// Drops the oldest non-heading lines until `text` fits [`HOT_MAX_BYTES`].
pub fn enforce_cap(text: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    while lines.join("\n").len() + 1 > HOT_MAX_BYTES {
        match lines
            .iter()
            .position(|line| !line.starts_with('#') && !line.trim().is_empty())
        {
            Some(index) => {
                lines.remove(index);
            }
            None => break,
        }
    }
    let mut out = lines.join("\n");
    if out.len() > HOT_MAX_BYTES {
        out = out.chars().take(HOT_MAX_BYTES).collect();
    }
    out.push('\n');
    out
}

/// Writes `text` through a temp file and a rename.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, text).map_err(|error| io_error(&tmp, error))?;
    std::fs::rename(&tmp, path).map_err(|error| io_error(path, error))
}

/// Clips `text` to `max` bytes on a character boundary.
pub fn clip_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}
