//! Secret-redacted, read-only workspace tools for registered projects.
//!
//! `workspace_list`, `workspace_read`, `workspace_grep`, `workspace_git_status` and
//! `workspace_git_diff` let an orchestrator or an external MCP surface inspect the canonical
//! project repo on the home without SSH or a local clone. Every path is relative to the
//! registered project root and is checked before it is touched: `..`, absolute paths and
//! symlinks that leave the root are refused, secret-bearing files (`.env*`, private keys,
//! credential stores) are denied and never listed or searched, every output line goes through
//! the redactor, and every result has a hard line and byte cap.

use serde_json::{Map, Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use super::tools::ToolError;

/// Hard cap on the bytes of text one call returns.
pub const OUTPUT_BYTE_CAP: usize = 64 * 1024;
/// Longest line returned verbatim; longer lines are cut.
const LINE_CHAR_CAP: usize = 400;
/// Largest file the grep walk opens.
const GREP_FILE_CAP: u64 = 1024 * 1024;
/// Most directory entries the grep and list walks visit.
const WALK_VISIT_CAP: usize = 20_000;
/// Defaults and ceilings for the bounded arguments.
const READ_LINES_DEFAULT: usize = 200;
const READ_LINES_MAX: usize = 1000;
const LIST_ENTRIES_DEFAULT: usize = 200;
const LIST_ENTRIES_MAX: usize = 1000;
const LIST_DEPTH_DEFAULT: usize = 3;
const LIST_DEPTH_MAX: usize = 8;
const GREP_MATCHES_DEFAULT: usize = 100;
const GREP_MATCHES_MAX: usize = 500;
const DIFF_LINES_DEFAULT: usize = 400;
const DIFF_LINES_MAX: usize = 2000;
const STATUS_LINES_MAX: usize = 300;

/// The names of the workspace tools.
pub const WORKSPACE_TOOLS: [&str; 5] = [
    "workspace_list",
    "workspace_read",
    "workspace_grep",
    "workspace_git_status",
    "workspace_git_diff",
];

/// Replaces exact secret values (the vault's own redaction) in text.
pub type ExactRedactor<'a> = &'a dyn Fn(&str) -> String;

/// Returns the tool definitions.
pub fn definitions() -> Vec<Value> {
    let project = json!({"type": "string", "description": "Registered project name."});
    vec![
        json!({
            "name": "workspace_list",
            "description": "Read-only: list files and directories of a registered project's repo on the home (optionally filtered by a glob such as `src/**/*.rs`). Secret files (.env*, private keys) and .git are never listed. Output is capped.",
            "inputSchema": {"type": "object", "properties": {
                "project": project,
                "path": {"type": "string", "description": "Directory relative to the project root (default `.`)."},
                "glob": {"type": "string", "description": "Filter on the relative path; `*`, `?` and `**` are supported."},
                "depth": {"type": "integer", "minimum": 1, "maximum": LIST_DEPTH_MAX, "description": "Deepest level to descend (default 3)."},
                "max_entries": {"type": "integer", "minimum": 1, "maximum": LIST_ENTRIES_MAX, "description": "Most entries (default 200)."}
            }, "required": ["project"]}
        }),
        json!({
            "name": "workspace_read",
            "description": "Read-only: read a bounded line range of one text file of a registered project's repo, secret-redacted. .env*, private keys and credential files are refused. Capped at 1000 lines and 64 KiB.",
            "inputSchema": {"type": "object", "properties": {
                "project": project,
                "path": {"type": "string", "description": "File relative to the project root."},
                "start_line": {"type": "integer", "minimum": 1, "description": "First line, 1-based (default 1)."},
                "max_lines": {"type": "integer", "minimum": 1, "maximum": READ_LINES_MAX, "description": "Most lines (default 200)."}
            }, "required": ["project", "path"]}
        }),
        json!({
            "name": "workspace_grep",
            "description": "Read-only: bounded literal-text search across a registered project's repo, secret-redacted. Secret files and binaries are skipped. Returns path, line number and the matching line.",
            "inputSchema": {"type": "object", "properties": {
                "project": project,
                "pattern": {"type": "string", "description": "Literal text to find."},
                "path": {"type": "string", "description": "Directory or file to search (default `.`)."},
                "glob": {"type": "string", "description": "Only search files whose relative path matches."},
                "ignore_case": {"type": "boolean", "description": "Case-insensitive (default false)."},
                "max_matches": {"type": "integer", "minimum": 1, "maximum": GREP_MATCHES_MAX, "description": "Most matches (default 100)."}
            }, "required": ["project", "pattern"]}
        }),
        json!({
            "name": "workspace_git_status",
            "description": "Read-only: `git status --short --branch` of a registered project's repo. Secret files are omitted. Output is capped.",
            "inputSchema": {"type": "object", "properties": {"project": project}, "required": ["project"]}
        }),
        json!({
            "name": "workspace_git_diff",
            "description": "Read-only: bounded, secret-redacted `git diff` of a registered project's repo (working tree, or the index with staged). Diffs of secret files are dropped. Capped at 2000 lines and 64 KiB.",
            "inputSchema": {"type": "object", "properties": {
                "project": project,
                "path": {"type": "string", "description": "Limit the diff to one path relative to the project root."},
                "staged": {"type": "boolean", "description": "Diff the index against HEAD (default false)."},
                "max_lines": {"type": "integer", "minimum": 1, "maximum": DIFF_LINES_MAX, "description": "Most lines (default 400)."}
            }, "required": ["project"]}
        }),
    ]
}

/// Runs one workspace tool against the project `root`.
pub fn run(tool: &str, root: &Path, args: &Map<String, Value>, exact: ExactRedactor<'_>) -> Result<Value, ToolError> {
    let root = root
        .canonicalize()
        .map_err(|error| ToolError::new("not_found", format!("project root is not readable: {error}")))?;
    match tool {
        "workspace_list" => list(&root, args),
        "workspace_read" => read(&root, args, exact),
        "workspace_grep" => grep(&root, args, exact),
        "workspace_git_status" => git_status(&root, exact),
        "workspace_git_diff" => git_diff(&root, args, exact),
        other => Err(ToolError::invalid(format!("unknown workspace tool: {other}"))),
    }
}

// ---------------------------------------------------------------------------------------
// Argument helpers
// ---------------------------------------------------------------------------------------

fn str_arg<'a>(args: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(ToolError::invalid(format!("{name} must be a string"))),
    }
}

fn bool_arg(args: &Map<String, Value>, name: &str) -> Result<bool, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(ToolError::invalid(format!("{name} must be a boolean"))),
    }
}

/// Reads a bounded positive integer: default when absent, clamped to `max`.
fn count_arg(args: &Map<String, Value>, name: &str, default: usize, max: usize) -> Result<usize, ToolError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(value) if value >= 1 => Ok(usize::try_from(value).unwrap_or(max).min(max)),
            _ => Err(ToolError::invalid(format!("{name} must be a positive integer"))),
        },
        Some(_) => Err(ToolError::invalid(format!("{name} must be an integer"))),
    }
}

// ---------------------------------------------------------------------------------------
// Path guard and denylist
// ---------------------------------------------------------------------------------------

/// A relative path that passed the guard.
struct Guarded {
    /// Canonical absolute path (inside the root).
    abs: PathBuf,
    /// Forward-slash path relative to the root (`.` for the root itself).
    rel: String,
}

/// Validates `raw` as a path inside `root` and resolves symlinks.
///
/// Refuses empty/absolute paths, NUL bytes, `..` components, denied names, and any path
/// whose canonical form leaves the root or lands on a denied name (a symlink to `.env`).
fn guard(root: &Path, raw: &str) -> Result<Guarded, ToolError> {
    if raw.contains('\0') {
        return Err(ToolError::refused("path contains a NUL byte"));
    }
    let candidate = Path::new(raw);
    if candidate.is_absolute() || raw.starts_with('~') {
        return Err(ToolError::refused("path must be relative to the project root"));
    }
    let mut clean = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if is_denied_name(&name) {
                    return Err(denied(raw));
                }
                clean.push(name.as_ref());
            }
            Component::CurDir => {}
            Component::ParentDir => return Err(ToolError::refused("path traversal (`..`) is not allowed")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(ToolError::refused("path must be relative to the project root"));
            }
        }
    }
    let joined = root.join(&clean);
    let abs = joined
        .canonicalize()
        .map_err(|_| ToolError::new("not_found", format!("no such path: {raw}")))?;
    let inside = abs
        .strip_prefix(root)
        .map_err(|_| ToolError::refused("path resolves outside the project root"))?;
    let mut parts = Vec::new();
    for component in inside.components() {
        let name = component.as_os_str().to_string_lossy().into_owned();
        if is_denied_name(&name) {
            return Err(denied(raw));
        }
        parts.push(name);
    }
    let rel = if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    };
    Ok(Guarded { abs, rel })
}

fn denied(raw: &str) -> ToolError {
    ToolError::refused(format!("{raw}: secret and credential files are not readable here"))
}

/// Returns whether one path component names a secret-bearing or internal file.
pub fn is_denied_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") || lower.starts_with(".env-") || lower.ends_with(".env") {
        return true;
    }
    if matches!(
        lower.as_str(),
        ".git"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".netrc"
            | "_netrc"
            | ".npmrc"
            | ".pypirc"
            | ".pgpass"
            | ".htpasswd"
            | ".git-credentials"
            | ".dockercfg"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
            | "authorized_keys"
            | "kubeconfig"
            | "secrets"
    ) {
        return true;
    }
    if lower.starts_with("id_rsa") || lower.starts_with("id_ed25519") || lower.starts_with("id_ecdsa") {
        return true;
    }
    if lower.contains("secret") || lower.starts_with("credentials") || lower.contains("private_key") {
        return true;
    }
    [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".asc",
        ".gpg",
        ".kdbx",
        ".ppk",
        ".tfvars",
        ".tfstate",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

/// Returns whether a `/`-separated relative path has any denied component.
fn rel_is_denied(rel: &str) -> bool {
    rel.split('/').any(is_denied_name)
}

/// Returns whether the leading bytes of a file mark it binary.
fn looks_binary(head: &[u8]) -> bool {
    head.contains(&0)
}

/// Returns whether leading text is an armoured private key.
fn looks_like_private_key(head: &str) -> bool {
    head.contains("PRIVATE KEY-----") || head.contains("PuTTY-User-Key-File")
}

// ---------------------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------------------

const SECRET_KEYWORDS: [&str; 10] = [
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "credential",
    "auth",
];

const TOKEN_PREFIXES: [&str; 17] = [
    "sk-",
    "sk_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "glpat-",
    "npm_",
    "pk_live",
    "rk_live",
    "AIza",
    "AKIA",
    "ya29.",
];

/// Line-by-line redactor with the state of a PEM block carried across lines.
pub struct LineRedactor<'a> {
    exact: ExactRedactor<'a>,
    in_pem: bool,
}

impl<'a> LineRedactor<'a> {
    /// Creates a redactor that also applies the vault's exact-value redaction.
    pub fn new(exact: ExactRedactor<'a>) -> Self {
        Self { exact, in_pem: false }
    }

    /// Redacts one line and truncates it to the line cap.
    pub fn line(&mut self, line: &str) -> String {
        let pem_marker = line.contains("PRIVATE KEY-----");
        if self.in_pem {
            if pem_marker && line.contains("END") {
                self.in_pem = false;
            }
            return "[REDACTED:private-key]".to_owned();
        }
        if pem_marker && line.contains("BEGIN") {
            self.in_pem = true;
            return "[REDACTED:private-key]".to_owned();
        }
        let exact = (self.exact)(line);
        let redacted = redact_patterns(&exact);
        truncate_chars(&redacted, LINE_CHAR_CAP)
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push('…');
    cut
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/' | b'+' | b'=')
}

/// Redacts well-known token shapes, secret-looking assignments, Bearer values and URL passwords.
pub fn redact_patterns(line: &str) -> String {
    let step = redact_url_userinfo(line);
    let step = redact_tokens(&step);
    let step = redact_bearer(&step);
    redact_assignments(&step)
}

fn redact_url_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(index) = rest.find("://") {
        let (head, tail) = rest.split_at(index + 3);
        out.push_str(head);
        let authority_end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        match tail[..authority_end].rfind('@') {
            Some(at) => {
                out.push_str("[REDACTED]");
                out.push_str(&tail[at..authority_end]);
            }
            None => out.push_str(&tail[..authority_end]),
        }
        rest = &tail[authority_end..];
    }
    out.push_str(rest);
    out
}

fn redact_tokens(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut index = 0;
    while index < bytes.len() {
        if is_token_char(bytes[index]) {
            let start = index;
            while index < bytes.len() && is_token_char(bytes[index]) {
                index += 1;
            }
            let word = &line[start..index];
            if word_is_token(word) {
                out.push_str("[REDACTED:token]");
            } else {
                out.push_str(word);
            }
        } else {
            let start = index;
            index += 1;
            while index < bytes.len() && !line.is_char_boundary(index) {
                index += 1;
            }
            out.push_str(&line[start..index]);
        }
    }
    out
}

fn word_is_token(word: &str) -> bool {
    if word.len() < 12 {
        return false;
    }
    if TOKEN_PREFIXES.iter().any(|prefix| word.starts_with(prefix)) {
        return true;
    }
    // A JWT: three dot-separated base64url parts starting with a JSON header.
    word.starts_with("eyJ") && word.matches('.').count() >= 2
}

fn redact_bearer(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let Some(index) = lower.find("bearer ") else {
        return line.to_owned();
    };
    let value_start = index + "bearer ".len();
    let value_len = line[value_start..]
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .unwrap_or(line.len() - value_start);
    if value_len == 0 {
        return line.to_owned();
    }
    let mut out = String::new();
    out.push_str(&line[..value_start]);
    out.push_str("[REDACTED]");
    out.push_str(&redact_bearer(&line[value_start + value_len..]));
    out
}

fn redact_assignments(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0;
    let mut search = 0;
    while search < lower.len() {
        let Some((position, keyword)) = SECRET_KEYWORDS
            .iter()
            .filter_map(|keyword| lower[search..].find(keyword).map(|at| (search + at, *keyword)))
            .min_by_key(|(at, _)| *at)
        else {
            break;
        };
        let mut index = position + keyword.len();
        // The rest of the key name and an optional closing quote.
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'-' | b'"' | b'\''))
        {
            index += 1;
        }
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        if index >= bytes.len() || !matches!(bytes[index], b'=' | b':') {
            search = position + keyword.len();
            continue;
        }
        index += 1;
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
        }
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        if index < bytes.len() && matches!(bytes[index], b'"' | b'\'') {
            index += 1;
        }
        let value_start = index;
        while index < bytes.len() && !matches!(bytes[index], b' ' | b'\t' | b'"' | b'\'' | b',' | b';' | b')' | b'}') {
            index += 1;
        }
        let value = &line[value_start..index];
        if value.len() >= 4 && !value.starts_with("[REDACTED") {
            out.push_str(&line[cursor..value_start]);
            out.push_str("[REDACTED]");
            cursor = index;
        }
        search = index.max(position + keyword.len());
    }
    out.push_str(&line[cursor..]);
    out
}

// ---------------------------------------------------------------------------------------
// Output budget
// ---------------------------------------------------------------------------------------

/// Tracks the byte budget of one result.
struct Budget {
    used: usize,
}

impl Budget {
    fn new() -> Self {
        Self { used: 0 }
    }

    /// Reserves room for `text` (plus a separator); false when the cap is reached.
    fn take(&mut self, text: &str) -> bool {
        let cost = text.len() + 1;
        if self.used + cost > OUTPUT_BYTE_CAP {
            return false;
        }
        self.used += cost;
        true
    }
}

// ---------------------------------------------------------------------------------------
// Glob
// ---------------------------------------------------------------------------------------

/// Matches `text` against a glob: `*` and `?` stay inside one path segment, `**` crosses them.
/// A pattern without `/` matches the file name only.
pub fn glob_match(pattern: &str, rel: &str) -> bool {
    if pattern.contains('/') {
        glob_bytes(pattern.as_bytes(), rel.as_bytes())
    } else {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        glob_bytes(pattern.as_bytes(), name.as_bytes())
    }
}

fn glob_bytes(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') => {
            if pattern.starts_with(b"**") {
                let mut rest = &pattern[2..];
                if rest.first() == Some(&b'/') {
                    rest = &rest[1..];
                }
                (0..=text.len()).any(|skip| glob_bytes(rest, &text[skip..]))
            } else {
                let rest = &pattern[1..];
                for skip in 0..=text.len() {
                    if glob_bytes(rest, &text[skip..]) {
                        return true;
                    }
                    if text.get(skip) == Some(&b'/') || skip == text.len() {
                        break;
                    }
                }
                false
            }
        }
        Some(b'?') => match text.first() {
            Some(byte) if *byte != b'/' => glob_bytes(&pattern[1..], &text[1..]),
            _ => false,
        },
        Some(byte) => text.first() == Some(byte) && glob_bytes(&pattern[1..], &text[1..]),
    }
}

// ---------------------------------------------------------------------------------------
// Walk
// ---------------------------------------------------------------------------------------

/// One surviving directory entry.
struct Entry {
    abs: PathBuf,
    rel: String,
    is_dir: bool,
    size: u64,
}

/// Walks `start` breadth-first without following symlinks, skipping denied names and
/// symlinks, up to `depth` levels and `WALK_VISIT_CAP` entries. Entries are sorted per
/// directory, so the order is deterministic. Returns the entries and whether the visit cap hit.
fn walk(root: &Path, start: &Guarded, depth: usize) -> (Vec<Entry>, bool) {
    let mut out = Vec::new();
    let mut capped = false;
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((start.abs.clone(), start.rel.clone(), 1usize));
    let mut visited = 0usize;
    while let Some((dir, rel, level)) = queue.pop_front() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        let mut names: Vec<_> = read.filter_map(Result::ok).collect();
        names.sort_by_key(std::fs::DirEntry::file_name);
        for entry in names {
            visited += 1;
            if visited > WALK_VISIT_CAP {
                capped = true;
                return (out, capped);
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_denied_name(&name) {
                continue;
            }
            // `file_type` does not follow symlinks: a link is neither listed nor entered.
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let child_rel = if rel == "." { name } else { format!("{rel}/{name}") };
            let abs = entry.path();
            debug_assert!(abs.starts_with(root));
            if kind.is_dir() {
                out.push(Entry {
                    abs: abs.clone(),
                    rel: child_rel.clone(),
                    is_dir: true,
                    size: 0,
                });
                if level < depth {
                    queue.push_back((abs, child_rel, level + 1));
                }
            } else if kind.is_file() {
                let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                out.push(Entry {
                    abs,
                    rel: child_rel,
                    is_dir: false,
                    size,
                });
            }
        }
    }
    (out, capped)
}

// ---------------------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------------------

fn list(root: &Path, args: &Map<String, Value>) -> Result<Value, ToolError> {
    let start = guard(root, str_arg(args, "path")?.unwrap_or("."))?;
    if !start.abs.is_dir() {
        return Err(ToolError::invalid(format!("{} is not a directory", start.rel)));
    }
    let glob = str_arg(args, "glob")?;
    let depth = count_arg(args, "depth", LIST_DEPTH_DEFAULT, LIST_DEPTH_MAX)?;
    let max = count_arg(args, "max_entries", LIST_ENTRIES_DEFAULT, LIST_ENTRIES_MAX)?;
    let (entries, visit_capped) = walk(root, &start, depth);
    let mut budget = Budget::new();
    let mut listed = Vec::new();
    let mut truncated = visit_capped;
    for entry in entries {
        if let Some(pattern) = glob {
            if entry.is_dir || !glob_match(pattern, &entry.rel) {
                continue;
            }
        }
        if listed.len() >= max || !budget.take(&entry.rel) {
            truncated = true;
            break;
        }
        listed.push(if entry.is_dir {
            json!({"path": entry.rel, "kind": "dir"})
        } else {
            json!({"path": entry.rel, "kind": "file", "size": entry.size})
        });
    }
    Ok(json!({"path": start.rel, "entries": listed, "truncated": truncated}))
}

fn read(root: &Path, args: &Map<String, Value>, exact: ExactRedactor<'_>) -> Result<Value, ToolError> {
    let raw = str_arg(args, "path")?.ok_or_else(|| ToolError::invalid("missing string argument path"))?;
    let target = guard(root, raw)?;
    if !target.abs.is_file() {
        return Err(ToolError::invalid(format!("{} is not a regular file", target.rel)));
    }
    let start_line = count_arg(args, "start_line", 1, usize::MAX)?;
    let max_lines = count_arg(args, "max_lines", READ_LINES_DEFAULT, READ_LINES_MAX)?;

    let mut file = File::open(&target.abs)?;
    let mut head = vec![0u8; 4096];
    let filled = file.read(&mut head)?;
    head.truncate(filled);
    if looks_binary(&head) {
        return Err(ToolError::refused(format!("{} is a binary file", target.rel)));
    }
    if looks_like_private_key(&String::from_utf8_lossy(&head)) {
        return Err(denied(raw));
    }
    let mut reader = BufReader::new(File::open(&target.abs)?);
    let mut redactor = LineRedactor::new(exact);
    let mut budget = Budget::new();
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut number = 0usize;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        // Bound one physical line so a huge single-line file cannot exhaust memory.
        let read = (&mut reader).take(1 << 20).read_until(b'\n', &mut buffer)?;
        if read == 0 {
            break;
        }
        number += 1;
        let text = String::from_utf8_lossy(&buffer);
        let text = text.trim_end_matches(['\n', '\r']);
        // Every line before the window still feeds the PEM state machine.
        let redacted = redactor.line(text);
        if number < start_line {
            continue;
        }
        if lines.len() >= max_lines || !budget.take(&redacted) {
            truncated = true;
            break;
        }
        lines.push(redacted);
    }
    let end = if lines.is_empty() {
        start_line.saturating_sub(1)
    } else {
        start_line + lines.len() - 1
    };
    Ok(json!({
        "path": target.rel,
        "start_line": start_line,
        "end_line": end,
        "text": lines.join("\n"),
        "truncated": truncated,
    }))
}

fn grep(root: &Path, args: &Map<String, Value>, exact: ExactRedactor<'_>) -> Result<Value, ToolError> {
    let pattern = str_arg(args, "pattern")?.ok_or_else(|| ToolError::invalid("missing string argument pattern"))?;
    if pattern.is_empty() {
        return Err(ToolError::invalid("pattern must not be empty"));
    }
    let start = guard(root, str_arg(args, "path")?.unwrap_or("."))?;
    let glob = str_arg(args, "glob")?;
    let ignore_case = bool_arg(args, "ignore_case")?;
    let max = count_arg(args, "max_matches", GREP_MATCHES_DEFAULT, GREP_MATCHES_MAX)?;
    let needle = if ignore_case {
        pattern.to_lowercase()
    } else {
        pattern.to_owned()
    };

    let files: Vec<Entry> = if start.abs.is_file() {
        vec![Entry {
            abs: start.abs.clone(),
            rel: start.rel.clone(),
            is_dir: false,
            size: start.abs.metadata().map(|meta| meta.len()).unwrap_or(0),
        }]
    } else {
        walk(root, &start, usize::MAX).0
    };
    let mut budget = Budget::new();
    let mut matches = Vec::new();
    let mut truncated = false;
    let mut scanned = 0usize;
    'files: for entry in files {
        if entry.is_dir || entry.size > GREP_FILE_CAP {
            continue;
        }
        if let Some(pattern) = glob {
            if !glob_match(pattern, &entry.rel) {
                continue;
            }
        }
        let Ok(file) = File::open(&entry.abs) else { continue };
        let mut reader = BufReader::new(file);
        let mut head = reader.fill_buf().map(<[u8]>::to_vec).unwrap_or_default();
        head.truncate(4096);
        if looks_binary(&head) || looks_like_private_key(&String::from_utf8_lossy(&head)) {
            continue;
        }
        scanned += 1;
        let mut redactor = LineRedactor::new(exact);
        let mut number = 0usize;
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            let Ok(read) = (&mut reader).take(1 << 20).read_until(b'\n', &mut buffer) else {
                break;
            };
            if read == 0 {
                break;
            }
            number += 1;
            let text = String::from_utf8_lossy(&buffer);
            let text = text.trim_end_matches(['\n', '\r']);
            let hit = if ignore_case {
                text.to_lowercase().contains(&needle)
            } else {
                text.contains(&needle)
            };
            // Run every line through the redactor so a PEM block's state is tracked.
            let redacted = redactor.line(text);
            if !hit {
                continue;
            }
            // Never confirm a secret by matching it: a match on redacted text only counts.
            let still_hit = if ignore_case {
                redacted.to_lowercase().contains(&needle)
            } else {
                redacted.contains(&needle)
            };
            if !still_hit {
                continue;
            }
            let item = json!({"path": entry.rel, "line": number, "text": redacted});
            if matches.len() >= max || !budget.take(&item.to_string()) {
                truncated = true;
                break 'files;
            }
            matches.push(item);
        }
    }
    Ok(json!({"pattern": pattern, "matches": matches, "files_scanned": scanned, "truncated": truncated}))
}

/// Runs git read-only in `root` and returns stdout text.
fn run_git(root: &Path, args: &[&str]) -> Result<String, ToolError> {
    let output = Command::new("git")
        .arg("--no-pager")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.pager=cat",
            "-c",
            "color.ui=never",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_PAGER", "cat")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EXTERNAL_DIFF", "")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| ToolError::new("io", format!("git: {error}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let first = message.lines().next().unwrap_or("git failed");
        return Err(ToolError::new(
            "refused",
            format!("git: {}", truncate_chars(first, 200)),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_status(root: &Path, exact: ExactRedactor<'_>) -> Result<Value, ToolError> {
    let text = run_git(root, &["status", "--short", "--branch", "--no-renames"])?;
    let mut redactor = LineRedactor::new(exact);
    let mut budget = Budget::new();
    let mut lines = Vec::new();
    let mut omitted = 0usize;
    let mut truncated = false;
    for line in text.lines() {
        // Branch line `## main...origin/main` has no path; entries are `XY path`.
        if !line.starts_with("##") && rel_is_denied(line.get(3..).unwrap_or("").trim_matches('"')) {
            omitted += 1;
            continue;
        }
        let redacted = redactor.line(line);
        if lines.len() >= STATUS_LINES_MAX || !budget.take(&redacted) {
            truncated = true;
            break;
        }
        lines.push(redacted);
    }
    Ok(json!({"status": lines.join("\n"), "omitted_secret_paths": omitted, "truncated": truncated}))
}

/// Pulls the path out of a `diff --git a/<path> b/<path>` header.
fn diff_header_denied(header: &str) -> bool {
    header
        .trim_start_matches("diff --git ")
        .split(" b/")
        .any(|part| rel_is_denied(part.trim_start_matches("a/").trim_matches('"')))
}

fn git_diff(root: &Path, args: &Map<String, Value>, exact: ExactRedactor<'_>) -> Result<Value, ToolError> {
    let path = match str_arg(args, "path")? {
        Some(raw) => Some(guard(root, raw)?.rel),
        None => None,
    };
    let staged = bool_arg(args, "staged")?;
    let max_lines = count_arg(args, "max_lines", DIFF_LINES_DEFAULT, DIFF_LINES_MAX)?;
    let mut git_args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames"];
    if staged {
        git_args.push("--cached");
    }
    git_args.push("--");
    if let Some(path) = path.as_deref() {
        if path != "." {
            git_args.push(path);
        }
    }
    let text = run_git(root, &git_args)?;
    let mut redactor = LineRedactor::new(exact);
    let mut budget = Budget::new();
    let mut lines = Vec::new();
    let mut omitted = 0usize;
    let mut truncated = false;
    let mut skipping = false;
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            skipping = diff_header_denied(line);
            if skipping {
                omitted += 1;
            }
        }
        if skipping {
            continue;
        }
        let redacted = redactor.line(line);
        if lines.len() >= max_lines || !budget.take(&redacted) {
            truncated = true;
            break;
        }
        lines.push(redacted);
    }
    Ok(json!({
        "staged": staged,
        "diff": lines.join("\n"),
        "omitted_secret_files": omitted,
        "truncated": truncated,
    }))
}
