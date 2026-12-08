//! Opt-in, secret-free request diagnostic for chat transport (ss-258).
//!
//! Off by default. When `STACKSPIRIT_CHAT_DIAG` is set, one line per chat request is
//! appended to `stackspirit-chat-diag.log` in the OS temp directory: operation, method,
//! host-less path (query stripped), status and the native session id. Bodies, tokens,
//! hosts and ports are never recorded. The file is truncated once it passes a small cap.

use std::io::Write;

const ENV_FLAG: &str = "STACKSPIRIT_CHAT_DIAG";
const FILE_NAME: &str = "stackspirit-chat-diag.log";
const MAX_BYTES: u64 = 64 * 1024;

/// Classifies a chat request by what it addresses.
#[must_use]
pub fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap_or(path);
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, segments.as_slice()) {
        ("GET", ["event"] | ["api", "event"]) => "event",
        (_, ["config", ..]) => "config",
        (_, ["provider", ..] | ["model", ..] | ["models", ..]) => "provider",
        ("GET", ["session"]) => "session_list",
        ("POST", ["session"]) => "session_create",
        ("GET", ["session", "status"]) => "session_status",
        ("GET", ["session", _]) => "session_lookup",
        ("GET", ["session", _, "message"]) => "log",
        ("POST", ["session", _, "message"]) => "message",
        ("POST", ["session", _, "prompt"]) => "prompt",
        ("PATCH" | "PUT", ["session", _]) => "model",
        (_, ["session", _, "abort"]) => "abort",
        ("POST", ["session", _, "model"]) => "model",
        ("POST", ["session", _, "compact" | "summarize"]) => "compact",
        (
            _,
            ["permission", ..]
            | ["session", _, "permission"]
            | ["session", _, "permission", _, "reply"]
            | ["session", _, "permissions", _],
        ) => "permission",
        (_, ["mcp", ..] | ["experimental", "mcp", ..] | ["api", "experimental", "mcp", ..]) => {
            "mcp"
        }
        (_, ["global", ..]) => "health",
        _ => "other",
    }
}

/// The native session id when the path addresses one.
#[must_use]
pub fn session_of(path: &str) -> Option<&str> {
    let path = path.split('?').next().unwrap_or(path);
    let mut segments = path.trim_matches('/').split('/');
    match (segments.next(), segments.next()) {
        (Some("session"), Some(id)) if id != "status" => Some(id),
        _ => None,
    }
}

/// Formats one diagnostic line (no host, no port, no body).
#[must_use]
pub fn format_line(method: &str, path: &str, status: Option<u16>) -> String {
    let clean = path.split('?').next().unwrap_or(path);
    let status = status.map_or_else(|| "error".to_owned(), |status| status.to_string());
    format!(
        "chat_request op={} method={method} path={clean} status={status} session={}",
        operation(method, path),
        session_of(path).unwrap_or("-"),
    )
}

static FORCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Forces the diagnostic on without touching the process environment (test hook).
pub fn force_enabled(on: bool) {
    FORCED.store(on, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the diagnostic is enabled.
#[must_use]
pub fn enabled() -> bool {
    FORCED.load(std::sync::atomic::Ordering::SeqCst)
        || std::env::var_os(ENV_FLAG).is_some_and(|value| !value.is_empty() && value != "0")
}

/// Records one request when the env flag is set.
pub fn record(method: &str, path: &str, status: Option<u16>) {
    if !enabled() {
        return;
    }
    let line = format_line(method, path, status);
    let file = std::env::temp_dir().join(FILE_NAME);
    if std::fs::metadata(&file).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(&file);
    }
    if let Ok(mut handle) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(handle, "{line}");
    }
}

/// Records one SSE attach decision (`op=event`): the path tried, the status and the prefix.
pub fn record_event(path: &str, status: Option<u16>, stream: bool, prefixed: bool) {
    if !enabled() {
        return;
    }
    let status = status.map_or_else(|| "error".to_owned(), |status| status.to_string());
    let line = format!(
        "chat_request op=event method=GET path={path} status={status} stream={stream} prefix={prefixed}"
    );
    let file = std::env::temp_dir().join(FILE_NAME);
    if let Ok(mut handle) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(handle, "{line}");
    }
}

/// Appends one raw takeover trace line (`takeover_*`) when the env flag is set.
///
/// Callers pass only secret-free facts: program path, argv with the surface redacted to a
/// prefix, spawn/exit status, redacted stderr lines and the grant kind/label/epoch.
pub fn record_takeover(line: &str) {
    if !enabled() {
        return;
    }
    let line: String = line.chars().filter(|c| *c != '\n' && *c != '\r').collect();
    let file = std::env::temp_dir().join(FILE_NAME);
    if std::fs::metadata(&file).is_ok_and(|meta| meta.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(&file);
    }
    if let Ok(mut handle) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(handle, "{line}");
    }
}

/// The first eight characters of a surface id, enough to correlate and not to impersonate.
#[must_use]
pub fn surface_prefix(surface: &str) -> String {
    let head: String = surface.chars().take(8).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_name_the_operation_without_host_query_or_body() {
        assert_eq!(
            format_line("POST", "/session/ses_abc/message?token=x", Some(404)),
            "chat_request op=message method=POST path=/session/ses_abc/message status=404 session=ses_abc"
        );
        assert_eq!(operation("POST", "/session/ses_abc/prompt"), "prompt");
        assert_eq!(operation("GET", "/session/ses_abc"), "session_lookup");
        assert_eq!(operation("POST", "/session/ses_abc/summarize"), "compact");
        assert_eq!(operation("PATCH", "/config"), "config");
        assert_eq!(operation("GET", "/provider"), "provider");
        assert_eq!(session_of("/session/status"), None);
    }
}
