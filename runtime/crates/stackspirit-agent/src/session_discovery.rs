//! Discovers the latest OpenCode session id from a live loopback `opencode serve`.
//!
//! `opencode serve` keeps its session history across agent restarts, so the id of the
//! orchestrator's conversation can be read back with `GET /session` instead of waiting for
//! a new bridged event. The request is strictly loopback, bounded in time and size, and
//! every failure is a quiet `None`: discovery is an optimization, never a start blocker.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Total wall-clock budget for one discovery attempt (connect + request + response).
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(3);
/// Largest response body that is parsed.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// Longest id that is accepted.
const MAX_ID: usize = 128;

/// Queries `GET /session` (then `GET /api/session` for OpenCode 2.x) on `127.0.0.1:port`.
///
/// `authorization` is the full `Authorization` header value, when the app needs one.
pub(crate) fn discover_native_session(port: u16, authorization: Option<&str>) -> Option<String> {
    if port == 0 {
        return None;
    }
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    for path in ["/session", "/api/session"] {
        let body = http_get(port, path, authorization, deadline)?;
        if let Ok(document) = serde_json::from_slice::<Value>(&body) {
            return latest_session_id(&document);
        }
        // A non-JSON 2xx (an HTML shell) means the 2.x prefix; try the next path.
    }
    None
}

/// Like [`discover_native_session`], but only sessions recorded in `directory` qualify.
///
/// `Ok(None)` means the server answered and no session lives in `directory`; `Err(())` means
/// the list could not be read, so nothing can be said about any session's directory.
pub(crate) fn discover_native_session_in(
    port: u16,
    authorization: Option<&str>,
    directory: &Path,
) -> Result<Option<String>, ()> {
    if port == 0 {
        return Err(());
    }
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    for path in ["/session", "/api/session"] {
        let Some(body) = http_request("GET", port, path, authorization, None, deadline) else {
            return Err(());
        };
        if let Ok(document) = serde_json::from_slice::<Value>(&body) {
            return Ok(latest_session_in(&document, Some(directory)));
        }
    }
    Err(())
}

/// Returns the recorded directory of session `id`: `Ok(Some(dir))`, `Ok(None)` when the
/// session is absent or records none, `Err(())` when the list could not be read.
pub(crate) fn session_directory(port: u16, authorization: Option<&str>, id: &str) -> Result<Option<String>, ()> {
    if port == 0 {
        return Err(());
    }
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    for path in ["/session", "/api/session"] {
        let Some(body) = http_request("GET", port, path, authorization, None, deadline) else {
            return Err(());
        };
        if let Ok(document) = serde_json::from_slice::<Value>(&body) {
            let found = session_list(&document)
                .into_iter()
                .flatten()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id))
                .and_then(directory_of);
            return Ok(found);
        }
    }
    Err(())
}

/// Creates an app session whose directory is `directory` and returns its id.
pub(crate) fn create_native_session(
    port: u16,
    authorization: Option<&str>,
    directory: &Path,
    title: &str,
) -> Option<String> {
    if port == 0 {
        return None;
    }
    let dir = directory.display().to_string();
    let body = serde_json::json!({"title": title, "location": {"directory": dir}, "directory": dir});
    let body = serde_json::to_vec(&body).ok()?;
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    for path in ["/api/session", "/session"] {
        let Some(reply) = http_request("POST", port, path, authorization, Some(&body), deadline) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&reply) else {
            continue;
        };
        let id = value
            .pointer("/data/id")
            .or_else(|| value.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)?;
        if !id.is_empty() && id.len() <= MAX_ID && !id.chars().any(|c| c.is_control() || c == '/') {
            return Some(id.to_owned());
        }
    }
    None
}

fn session_list(document: &Value) -> Option<&Vec<Value>> {
    match document {
        Value::Array(items) => Some(items),
        Value::Object(map) => ["data", "sessions", "items"]
            .iter()
            .find_map(|key| map.get(*key).and_then(Value::as_array)),
        _ => None,
    }
}

fn directory_of(entry: &Value) -> Option<String> {
    entry
        .get("directory")
        .or_else(|| entry.pointer("/location/directory"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn same_dir(a: &str, b: &Path) -> bool {
    let a = Path::new(a.trim_end_matches('/'));
    let b = Path::new(b.as_os_str().to_str().unwrap_or_default().trim_end_matches('/'));
    a == b
}

/// Returns whether a recorded session directory names `checkout`.
pub(crate) fn directory_matches(recorded: &str, checkout: &Path) -> bool {
    same_dir(recorded, checkout)
}

/// Picks the most recently updated top-level, non-archived session id.
///
/// Accepts a bare array or an object wrapping one under `data`, `sessions` or `items`.
/// Without any timestamps the first usable entry wins.
pub(crate) fn latest_session_id(document: &Value) -> Option<String> {
    latest_session_in(document, None)
}

/// [`latest_session_id`] restricted to sessions recorded in `directory`, when given.
///
/// A session that records no directory cannot be shown to live in `directory`, so it is
/// skipped whenever a directory is required.
pub(crate) fn latest_session_in(document: &Value, directory: Option<&Path>) -> Option<String> {
    let list = session_list(document)?;
    let mut best: Option<(i64, usize, String)> = None;
    for (index, entry) in list.iter().enumerate() {
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || id.len() > MAX_ID || id.chars().any(|c| c.is_control() || c == '/') {
            continue;
        }
        if let Some(required) = directory
            && !directory_of(entry).is_some_and(|recorded| same_dir(&recorded, required))
        {
            continue;
        }
        let time = entry.get("time");
        if time.and_then(|t| t.get("archived")).is_some_and(|v| !v.is_null()) {
            continue;
        }
        let child = ["parentID", "parentId", "parent_id"]
            .iter()
            .any(|key| entry.get(*key).is_some_and(|v| !v.is_null()));
        if child {
            continue;
        }
        let updated = time
            .and_then(|t| t.get("updated").or_else(|| t.get("created")))
            .and_then(Value::as_i64)
            .unwrap_or(i64::MIN);
        // Strictly greater keeps the first entry on ties and when no timestamps exist.
        if best.as_ref().is_none_or(|(current, _, _)| updated > *current) {
            best = Some((updated, index, id.to_owned()));
        }
    }
    best.map(|(_, _, id)| id)
}

/// Result of one authenticated health probe of the app's loopback API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    /// The app answered an authenticated request with a 2xx.
    Healthy,
    /// The app answered the credential with a 401, 403 or 5xx.
    Failed,
    /// Nothing could be said: no connection, no parsable answer.
    Unknown,
}

/// Probes `GET /session` then `GET /api/session` with the service credential.
///
/// Only an HTTP answer decides: a refused connection or a timeout is `Unknown`, never a
/// failure, so a slow start is not reported as a broken app.
pub(crate) fn probe_health(port: u16, authorization: &str) -> Probe {
    if port == 0 {
        return Probe::Unknown;
    }
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let mut result = Probe::Unknown;
    for path in ["/session", "/api/session"] {
        match http_status(port, path, authorization, deadline) {
            Some(200..=299) => return Probe::Healthy,
            Some(401 | 403 | 500..=599) => return Probe::Failed,
            Some(_) => result = Probe::Unknown,
            None => return result,
        }
    }
    result
}

fn http_status(port: u16, path: &str, authorization: &str, deadline: Instant) -> Option<u16> {
    let remaining = |deadline: Instant| deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, remaining(deadline)?).ok()?;
    stream.set_write_timeout(remaining(deadline)).ok()?;
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nAuthorization: {authorization}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 1024];
    while !raw.windows(2).any(|window| window == b"\r\n") && raw.len() < 8192 {
        stream.set_read_timeout(remaining(deadline)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
            Err(_) => return None,
        }
    }
    let line_end = raw.windows(2).position(|window| window == b"\r\n").unwrap_or(raw.len());
    std::str::from_utf8(&raw[..line_end])
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

fn http_get(port: u16, path: &str, authorization: Option<&str>, deadline: Instant) -> Option<Vec<u8>> {
    http_request("GET", port, path, authorization, None, deadline)
}

fn http_request(
    method: &str,
    port: u16,
    path: &str,
    authorization: Option<&str>,
    body: Option<&[u8]>,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let remaining = |deadline: Instant| deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, remaining(deadline)?).ok()?;
    stream.set_write_timeout(remaining(deadline)).ok()?;
    let mut request = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\n");
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    if let Some(value) = authorization {
        request.push_str("Authorization: ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    if let Some(body) = body {
        stream.write_all(body).ok()?;
    }
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        stream.set_read_timeout(remaining(deadline)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if raw.len() > MAX_BODY + 16 * 1024 {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Option<Vec<u8>> {
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let body = &raw[split + 4..];
    let mut lines = head.lines();
    let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let chunked = lines.any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    let body = if chunked { dechunk(body)? } else { body.to_vec() };
    (body.len() <= MAX_BODY).then_some(body)
}

fn dechunk(mut input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = input.windows(2).position(|window| window == b"\r\n")?;
        let size_text = std::str::from_utf8(&input[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if input.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_latest_updated_top_level_session() {
        let doc = json!([
            {"id": "ses_old", "time": {"updated": 10}},
            {"id": "ses_child", "parentID": "ses_old", "time": {"updated": 99}},
            {"id": "ses_archived", "time": {"updated": 98, "archived": 5}},
            {"id": "ses_new", "time": {"updated": 50}},
        ]);
        assert_eq!(latest_session_id(&doc).as_deref(), Some("ses_new"));
    }

    #[test]
    fn directory_filter_skips_other_and_unrecorded_directories() {
        let doc = json!([
            {"id": "ses_elsewhere", "directory": "/orch/global", "time": {"updated": 99}},
            {"id": "ses_unknown", "time": {"updated": 98}},
            {"id": "ses_ok", "directory": "/work/cloud/", "time": {"updated": 10}},
            {"id": "ses_v2", "location": {"directory": "/work/cloud"}, "time": {"updated": 5}},
        ]);
        let dir = Path::new("/work/cloud");
        assert_eq!(latest_session_in(&doc, Some(dir)).as_deref(), Some("ses_ok"));
        assert_eq!(latest_session_in(&doc, Some(Path::new("/nope"))), None);
        assert_eq!(latest_session_in(&doc, None).as_deref(), Some("ses_elsewhere"));
    }

    #[test]
    fn handles_wrapped_and_untimed_lists() {
        let doc = json!({"data": [{"id": "ses_a"}, {"id": "ses_b"}]});
        assert_eq!(latest_session_id(&doc).as_deref(), Some("ses_a"));
        assert_eq!(latest_session_id(&json!([])), None);
        assert_eq!(latest_session_id(&json!("nope")), None);
    }

    #[test]
    fn dechunks_bodies() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n[{\"\r\n4\r\nid\":\r\n0\r\n\r\n";
        assert_eq!(parse_response(raw).unwrap(), b"[{\"id\":");
    }
}
