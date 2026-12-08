//! Harness-scoped MCP inventory and attach/detach.
//!
//! MCP servers are configured per harness on each machine: StackSpirit's OpenCode
//! (`~/.config/opencode/opencode.json`), Claude Code (`~/.claude.json`), Antigravity
//! (`~/.gemini/antigravity/mcp_config.json`), Gemini CLI, Cursor and Codex
//! (`~/.codex/config.toml`). This module reads those files, returns a secret-redacted
//! inventory (names, transport, command/URL, which harnesses have each server), and
//! attaches or detaches one server on one harness.
//!
//! Safety rules:
//! - The renderer view never carries an env value, header value, URL query/userinfo or a
//!   token-looking argument. Attaching copies the raw entry host-side from a harness that
//!   already has it, so secrets are never round-tripped through the UI.
//! - A write changes exactly one entry: the file is parsed, one key is inserted or removed
//!   and everything else is preserved (key order kept). A file that is not valid JSON
//!   (or an unexpected shape) is refused rather than overwritten. Writes are atomic.
//! - Codex TOML is edited as text: only the `[mcp_servers.<name>]` blocks change.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::error::{SpiritError, SpiritErrorCode};
use crate::harnesses::{HarnessProbeTarget, HarnessTargetKind};
use crate::ssh::{CommandRunner, SshRemote};

/// Harness ids that have a known MCP config file.
pub const MCP_HARNESS_IDS: [&str; 6] = [
    "opencode",
    "claude-code",
    "antigravity",
    "gemini-cli",
    "codex",
    "cursor-cli",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Opencode,
    Claude,
    Antigravity,
    Gemini,
    Cursor,
    CodexToml,
}

struct HarnessConfig {
    id: &'static str,
    label: &'static str,
    rel_path: &'static str,
    dialect: Dialect,
}

const CONFIGS: [HarnessConfig; 6] = [
    HarnessConfig {
        id: "opencode",
        label: "OpenCode (StackSpirit built-in)",
        rel_path: ".config/opencode/opencode.json",
        dialect: Dialect::Opencode,
    },
    HarnessConfig {
        id: "claude-code",
        label: "Claude Code",
        rel_path: ".claude.json",
        dialect: Dialect::Claude,
    },
    HarnessConfig {
        id: "antigravity",
        label: "Antigravity",
        rel_path: ".gemini/antigravity/mcp_config.json",
        dialect: Dialect::Antigravity,
    },
    HarnessConfig {
        id: "gemini-cli",
        label: "Gemini CLI",
        rel_path: ".gemini/settings.json",
        dialect: Dialect::Gemini,
    },
    HarnessConfig {
        id: "codex",
        label: "Codex",
        rel_path: ".codex/config.toml",
        dialect: Dialect::CodexToml,
    },
    HarnessConfig {
        id: "cursor-cli",
        label: "Cursor",
        rel_path: ".cursor/mcp.json",
        dialect: Dialect::Cursor,
    },
];

fn config_for(id: &str) -> Result<&'static HarnessConfig, SpiritError> {
    let id = if id == "cursor" { "cursor-cli" } else { id };
    CONFIGS
        .iter()
        .find(|config| config.id == id)
        .ok_or_else(|| SpiritError::invalid_input("harness", "has no known MCP config file"))
}

/// MCP transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// A local process over stdio.
    Stdio,
    /// Streamable HTTP.
    Http,
    /// Server-sent events.
    Sse,
}

/// Reads and writes harness config files relative to the machine's home directory.
#[async_trait]
pub trait McpConfigIo: Send + Sync {
    /// Reads a file, or `None` when it does not exist.
    async fn read(&self, rel_path: &str) -> Result<Option<String>, SpiritError>;
    /// Atomically replaces (or creates) a file.
    async fn write(&self, rel_path: &str, content: &str) -> Result<(), SpiritError>;
}

/// Config access on this Mac.
#[derive(Debug, Clone)]
pub struct LocalConfigIo {
    home: PathBuf,
}

impl LocalConfigIo {
    /// Builds access rooted at an explicit home directory.
    #[must_use]
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// Builds access rooted at `$HOME`.
    pub fn for_home() -> Result<Self, SpiritError> {
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
            .ok_or_else(|| {
                SpiritError::new(SpiritErrorCode::Io, "could not resolve the home directory")
            })?;
        Ok(Self::new(home))
    }
}

#[async_trait]
impl McpConfigIo for LocalConfigIo {
    async fn read(&self, rel_path: &str) -> Result<Option<String>, SpiritError> {
        let path = self.home.join(rel_path);
        let read = tokio::task::spawn_blocking(move || std::fs::read(path))
            .await
            .map_err(|_| SpiritError::new(SpiritErrorCode::Internal, "config read task failed"))?;
        match read {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(SpiritError::io("reading a harness config", &error)),
        }
    }

    async fn write(&self, rel_path: &str, content: &str) -> Result<(), SpiritError> {
        let path = self.home.join(rel_path);
        let content = content.to_owned();
        tokio::task::spawn_blocking(move || write_atomic(&path, &content))
            .await
            .map_err(|_| SpiritError::new(SpiritErrorCode::Internal, "config write task failed"))?
    }
}

fn write_atomic(path: &Path, content: &str) -> Result<(), SpiritError> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| SpiritError::new(SpiritErrorCode::Io, "config path has no parent"))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| SpiritError::io("creating the config directory", &error))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| SpiritError::io("creating a temporary config", &error))?;
    temp.write_all(content.as_bytes())
        .map_err(|error| SpiritError::io("writing the config", &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Keep the existing mode; a new file is owner-only because it may hold env values.
        let mode = std::fs::metadata(path).map_or(0o600, |meta| meta.permissions().mode() & 0o777);
        let _ = std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(mode));
    }
    temp.persist(path)
        .map_err(|error| SpiritError::io("replacing the config", &error.error))?;
    Ok(())
}

/// Config access on the Home VPS over the app-owned SSH connection.
#[derive(Debug, Clone)]
pub struct RemoteConfigIo {
    remote: SshRemote,
}

impl RemoteConfigIo {
    /// Builds access over one SSH remote.
    #[must_use]
    pub fn new(remote: SshRemote) -> Self {
        Self { remote }
    }
}

#[async_trait]
impl McpConfigIo for RemoteConfigIo {
    async fn read(&self, rel_path: &str) -> Result<Option<String>, SpiritError> {
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "f=\"$HOME/$1\"; if [ -f \"$f\" ]; then cat \"$f\"; else exit 3; fi".to_owned(),
            "sh".to_owned(),
            rel_path.to_owned(),
        ];
        let output = self.remote.run(&argv).await?;
        match output.status {
            0 => Ok(Some(output.stdout_text())),
            3 => Ok(None),
            code => Err(SpiritError::new(
                SpiritErrorCode::Remote,
                format!("reading a harness config on the Home VPS exited with status {code}"),
            )),
        }
    }

    async fn write(&self, rel_path: &str, content: &str) -> Result<(), SpiritError> {
        let argv = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "f=\"$HOME/$1\"; mkdir -p \"$(dirname \"$f\")\" && t=\"$f.stackspirit.tmp\" && umask 077 \
             && cat > \"$t\" && { [ ! -f \"$f\" ] || chmod --reference=\"$f\" \"$t\" 2>/dev/null || true; } \
             && mv \"$t\" \"$f\""
                .to_owned(),
            "sh".to_owned(),
            rel_path.to_owned(),
        ];
        let output = self
            .remote
            .run_with_stdin(
                &argv,
                content.as_bytes().to_vec(),
                crate::ssh::command::WRITE_TIMEOUT,
                crate::ssh::command::OUTPUT_CAP_BYTES,
            )
            .await?;
        if output.success() {
            Ok(())
        } else {
            Err(SpiritError::new(
                SpiritErrorCode::Remote,
                format!(
                    "writing a harness config on the Home VPS exited with status {}",
                    output.status
                ),
            ))
        }
    }
}

/// Builds the right config access for a probe target.
pub fn config_io_for(
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> Result<Arc<dyn McpConfigIo>, SpiritError> {
    Ok(match target {
        HarnessProbeTarget::Local => Arc::new(LocalConfigIo::for_home()?),
        HarnessProbeTarget::HomeVps { target, options } => Arc::new(RemoteConfigIo::new(
            SshRemote::new(runner, target.clone(), options.clone()),
        )),
    })
}

/// A server with its secrets. Never serialized and never leaves this module except into a
/// config file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawServer {
    name: String,
    transport: McpTransport,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    variables: Vec<(String, String)>,
    headers: Vec<(String, String)>,
}

/// One MCP server across the harnesses of one machine, secret-redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerView {
    /// Server name (the config key).
    pub name: String,
    /// Transport.
    pub transport: McpTransport,
    /// Stdio executable.
    pub command: Option<String>,
    /// Stdio arguments with secret-looking values redacted.
    pub args: Vec<String>,
    /// Remote URL without userinfo, query or fragment.
    pub url: Option<String>,
    /// Names of env variables set for the server. Values are never returned.
    pub env_keys: Vec<String>,
    /// Names of headers set for the server. Values are never returned.
    pub header_keys: Vec<String>,
    /// Harness ids that have this server enabled on this machine.
    pub enabled_harnesses: Vec<String>,
}

/// One harness's MCP config state on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpHarnessView {
    /// Harness id.
    pub harness_id: String,
    /// Display label.
    pub label: String,
    /// True when the config file exists and parsed.
    pub config_present: bool,
    /// Server names enabled on this harness.
    pub servers: Vec<String>,
}

/// The harness-scoped MCP inventory for one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpInventory {
    /// Where it was read.
    pub target: HarnessTargetKind,
    /// Every distinct server by name.
    pub servers: Vec<McpServerView>,
    /// Every supported harness.
    pub harnesses: Vec<McpHarnessView>,
    /// Safe warnings (an unreadable or unparsable file).
    pub warnings: Vec<String>,
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "key",
        "secret",
        "password",
        "passwd",
        "auth",
        "credential",
        "bearer",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn redact_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push("<redacted>".to_owned());
            redact_next = false;
            continue;
        }
        if let Some((key, _)) = arg.split_once('=') {
            if is_secret_key(key) {
                out.push(format!("{key}=<redacted>"));
                continue;
            }
        }
        if arg.starts_with('-') && is_secret_key(arg) {
            redact_next = true;
            out.push(arg.chars().take(80).collect());
            continue;
        }
        let cleaned = crate::error::redact(arg);
        // A long opaque token-like argument is never worth showing.
        let looks_opaque = cleaned.len() >= 32
            && !cleaned.contains(['/', '.', ' ', '@', ':'])
            && cleaned
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        out.push(if looks_opaque {
            "<redacted>".to_owned()
        } else {
            cleaned.chars().take(200).collect()
        });
    }
    out
}

fn redact_url(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let had_extra =
        url.contains(['?', '#']) || url.split("://").nth(1).is_some_and(|r| r.contains('@'));
    let base = if scheme.is_empty() {
        rest.to_owned()
    } else {
        format!("{scheme}://{rest}")
    };
    let base: String = base.chars().take(200).collect();
    if had_extra {
        format!("{base}?<redacted>")
    } else {
        base
    }
}

impl RawServer {
    fn view(&self, enabled_harnesses: Vec<String>) -> McpServerView {
        McpServerView {
            name: self.name.clone(),
            transport: self.transport,
            command: self
                .command
                .as_ref()
                .map(|c| crate::error::redact(c).chars().take(200).collect()),
            args: redact_args(&self.args),
            url: self.url.as_deref().map(redact_url),
            env_keys: self.variables.iter().map(|(k, _)| k.clone()).collect(),
            header_keys: self.headers.iter().map(|(k, _)| k.clone()).collect(),
            enabled_harnesses,
        }
    }
}

fn validate_server_name(name: &str) -> Result<(), SpiritError> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(SpiritError::invalid_input(
            "name",
            "must be 1-64 letters, digits, '-' or '_'",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- JSON dialects

fn string_map(value: Option<&Value>) -> Vec<(String, String)> {
    value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_str().map_or_else(String::new, str::to_owned),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn servers_key(dialect: Dialect) -> &'static str {
    if dialect == Dialect::Opencode {
        "mcp"
    } else {
        "mcpServers"
    }
}

/// Parses one JSON entry. Returns `None` for a disabled or unrecognizable entry.
fn parse_json_entry(dialect: Dialect, name: &str, entry: &Value) -> Option<RawServer> {
    let object = entry.as_object()?;
    if object.get("enabled").and_then(Value::as_bool) == Some(false)
        || object.get("disabled").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
    let mut server = RawServer {
        name: name.to_owned(),
        transport: McpTransport::Stdio,
        command: None,
        args: Vec::new(),
        url: None,
        variables: Vec::new(),
        headers: string_map(object.get("headers")),
    };
    if dialect == Dialect::Opencode {
        if kind == "remote" {
            server.transport = McpTransport::Http;
            server.url = Some(object.get("url")?.as_str()?.to_owned());
        } else {
            let mut parts = object
                .get("command")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str);
            server.command = Some(parts.next()?.to_owned());
            server.args = parts.map(str::to_owned).collect();
            server.variables = string_map(object.get("environment"));
        }
        return Some(server);
    }
    if let Some(command) = object.get("command").and_then(Value::as_str) {
        server.command = Some(command.to_owned());
        server.args = object
            .get("args")
            .and_then(Value::as_array)
            .map(|args| {
                args.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        server.variables = string_map(object.get("env"));
        return Some(server);
    }
    let (url, default_transport) = if let Some(url) = object.get("httpUrl").and_then(Value::as_str)
    {
        (url, McpTransport::Http)
    } else if let Some(url) = object.get("serverUrl").and_then(Value::as_str) {
        (url, McpTransport::Http)
    } else {
        let url = object.get("url").and_then(Value::as_str)?;
        let transport = if dialect == Dialect::Gemini {
            McpTransport::Sse
        } else {
            McpTransport::Http
        };
        (url, transport)
    };
    server.url = Some(url.to_owned());
    server.transport = if kind == "sse" {
        McpTransport::Sse
    } else if kind == "http" {
        McpTransport::Http
    } else {
        default_transport
    };
    Some(server)
}

fn render_json_entry(dialect: Dialect, server: &RawServer) -> Value {
    let headers = |map: &mut Map<String, Value>| {
        if !server.headers.is_empty() {
            map.insert(
                "headers".to_owned(),
                Value::Object(
                    server
                        .headers
                        .iter()
                        .map(|(k, v)| (k.clone(), json!(v)))
                        .collect(),
                ),
            );
        }
    };
    let env_object = || -> Value {
        Value::Object(
            server
                .variables
                .iter()
                .map(|(k, v)| (k.clone(), json!(v)))
                .collect(),
        )
    };
    let mut map = Map::new();
    match (dialect, server.transport) {
        (Dialect::Opencode, McpTransport::Stdio) => {
            let mut command = vec![json!(server.command.clone().unwrap_or_default())];
            command.extend(server.args.iter().map(|a| json!(a)));
            map.insert("type".into(), json!("local"));
            map.insert("command".into(), Value::Array(command));
            if !server.variables.is_empty() {
                map.insert("environment".into(), env_object());
            }
            map.insert("enabled".into(), json!(true));
        }
        (Dialect::Opencode, _) => {
            map.insert("type".into(), json!("remote"));
            map.insert("url".into(), json!(server.url.clone().unwrap_or_default()));
            headers(&mut map);
            map.insert("enabled".into(), json!(true));
        }
        (_, McpTransport::Stdio) => {
            if dialect == Dialect::Claude {
                map.insert("type".into(), json!("stdio"));
            }
            map.insert(
                "command".into(),
                json!(server.command.clone().unwrap_or_default()),
            );
            map.insert("args".into(), json!(server.args));
            if !server.variables.is_empty() {
                map.insert("env".into(), env_object());
            }
        }
        (_, transport) => {
            let url = json!(server.url.clone().unwrap_or_default());
            match dialect {
                Dialect::Claude => {
                    map.insert(
                        "type".into(),
                        json!(if transport == McpTransport::Sse {
                            "sse"
                        } else {
                            "http"
                        }),
                    );
                    map.insert("url".into(), url);
                }
                Dialect::Antigravity => {
                    map.insert("serverUrl".into(), url);
                }
                Dialect::Gemini => {
                    let key = if transport == McpTransport::Sse {
                        "url"
                    } else {
                        "httpUrl"
                    };
                    map.insert(key.into(), url);
                }
                _ => {
                    map.insert("url".into(), url);
                }
            }
            headers(&mut map);
        }
    }
    Value::Object(map)
}

fn parse_json_doc(text: &str) -> Result<Value, SpiritError> {
    let trimmed = text.trim_start_matches('\u{feff}');
    if trimmed.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(trimmed).map_err(|_| {
        SpiritError::new(
            SpiritErrorCode::Parse,
            "the harness config is not plain JSON",
        )
        .with_hint("Fix or simplify the file by hand; StackSpirit will not overwrite it.")
    })
}

// ---------------------------------------------------------------- Codex TOML

fn toml_unquote(value: &str) -> Option<String> {
    let value = value.trim();
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn toml_quote(value: &str) -> String {
    let escaped: String = value
        .chars()
        .filter(|c| !c.is_control())
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            other => vec![other],
        })
        .collect();
    format!("\"{escaped}\"")
}

fn toml_string_array(value: &str) -> Vec<String> {
    let inner = value.trim().trim_start_matches('[').trim_end_matches(']');
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_string = false;
    let mut escaped = false;
    for c in inner.chars() {
        if in_string {
            if escaped {
                current.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
                out.push(std::mem::take(&mut current));
            } else {
                current.push(c);
            }
        } else if c == '"' {
            in_string = true;
        }
    }
    out
}

/// Returns `(header table path, line index range)` blocks. A header line starts a block.
fn toml_header(line: &str) -> Option<&str> {
    let line = line.trim();
    if line.starts_with("[[") {
        return Some(line.trim_start_matches('[').trim_end_matches(']'));
    }
    line.strip_prefix('[')?.split(']').next()
}

fn parse_codex(text: &str) -> Vec<RawServer> {
    let mut servers: Vec<RawServer> = Vec::new();
    let mut current: Option<(usize, bool)> = None; // (index, in env/headers subtable kind)
    let mut sub: Option<&'static str> = None;
    for line in text.lines() {
        if let Some(header) = toml_header(line) {
            sub = None;
            current = None;
            let mut parts = header.trim().split('.');
            if parts.next() == Some("mcp_servers") {
                if let Some(name) = parts.next() {
                    let name = name.trim().trim_matches('"').to_owned();
                    let index = servers
                        .iter()
                        .position(|s| s.name == name)
                        .unwrap_or_else(|| {
                            servers.push(RawServer {
                                name,
                                transport: McpTransport::Stdio,
                                command: None,
                                args: Vec::new(),
                                url: None,
                                variables: Vec::new(),
                                headers: Vec::new(),
                            });
                            servers.len() - 1
                        });
                    current = Some((index, true));
                    sub = match parts.next().map(str::trim) {
                        Some("env") => Some("env"),
                        Some("http_headers" | "headers") => Some("headers"),
                        _ => None,
                    };
                }
            }
            continue;
        }
        let Some((index, _)) = current else { continue };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim().trim_matches('"'), value.trim());
        let server = &mut servers[index];
        match sub {
            Some("env") => server
                .variables
                .push((key.to_owned(), toml_unquote(value).unwrap_or_default())),
            Some(_) => server
                .headers
                .push((key.to_owned(), toml_unquote(value).unwrap_or_default())),
            None => match key {
                "command" => server.command = toml_unquote(value),
                "args" => server.args = toml_string_array(value),
                "url" => {
                    server.url = toml_unquote(value);
                    server.transport = McpTransport::Http;
                }
                "enabled" if value == "false" => server.name.clear(),
                _ => {}
            },
        }
    }
    servers.retain(|s| !s.name.is_empty() && (s.command.is_some() || s.url.is_some()));
    servers
}

fn codex_remove(text: &str, name: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.split_inclusive('\n') {
        if let Some(header) = toml_header(line) {
            let mut parts = header.trim().split('.');
            skipping = parts.next() == Some("mcp_servers")
                && parts
                    .next()
                    .is_some_and(|n| n.trim().trim_matches('"') == name);
        }
        if !skipping {
            out.push_str(line);
        }
    }
    out
}

fn codex_render(server: &RawServer) -> String {
    let mut block = format!("[mcp_servers.{}]\n", server.name);
    if server.transport == McpTransport::Stdio {
        block.push_str(&format!(
            "command = {}\n",
            toml_quote(server.command.as_deref().unwrap_or(""))
        ));
        let args: Vec<String> = server.args.iter().map(|a| toml_quote(a)).collect();
        block.push_str(&format!("args = [{}]\n", args.join(", ")));
    } else {
        block.push_str(&format!(
            "url = {}\n",
            toml_quote(server.url.as_deref().unwrap_or(""))
        ));
    }
    if !server.variables.is_empty() {
        block.push_str(&format!("\n[mcp_servers.{}.{}]\n", server.name, "env"));
        for (k, v) in &server.variables {
            block.push_str(&format!("{} = {}\n", toml_quote(k), toml_quote(v)));
        }
    }
    if !server.headers.is_empty() {
        block.push_str(&format!("\n[mcp_servers.{}.http_headers]\n", server.name));
        for (k, v) in &server.headers {
            block.push_str(&format!("{} = {}\n", toml_quote(k), toml_quote(v)));
        }
    }
    block
}

// ---------------------------------------------------------------- read / toggle

fn parse_servers(config: &HarnessConfig, text: &str) -> Result<Vec<RawServer>, SpiritError> {
    if config.dialect == Dialect::CodexToml {
        return Ok(parse_codex(text));
    }
    let doc = parse_json_doc(text)?;
    let Some(map) = doc
        .get(servers_key(config.dialect))
        .and_then(Value::as_object)
    else {
        return Ok(Vec::new());
    };
    Ok(map
        .iter()
        .filter_map(|(name, entry)| parse_json_entry(config.dialect, name, entry))
        .collect())
}

/// Lists the MCP servers of every supported harness on one machine, redacted.
pub async fn list_harness_mcps(io: &dyn McpConfigIo, target: HarnessTargetKind) -> McpInventory {
    let mut warnings = Vec::new();
    let mut harnesses = Vec::new();
    let mut merged: Vec<(RawServer, Vec<String>)> = Vec::new();
    for config in &CONFIGS {
        let mut view = McpHarnessView {
            harness_id: config.id.to_owned(),
            label: config.label.to_owned(),
            config_present: false,
            servers: Vec::new(),
        };
        match io.read(config.rel_path).await {
            Ok(Some(text)) => match parse_servers(config, &text) {
                Ok(servers) => {
                    view.config_present = true;
                    for server in servers {
                        view.servers.push(server.name.clone());
                        if let Some((_, harness_ids)) =
                            merged.iter_mut().find(|(s, _)| s.name == server.name)
                        {
                            harness_ids.push(config.id.to_owned());
                        } else {
                            merged.push((server, vec![config.id.to_owned()]));
                        }
                    }
                }
                Err(error) => warnings.push(format!("{}: {}", config.label, error.message)),
            },
            Ok(None) => {}
            Err(error) => warnings.push(format!("{}: {}", config.label, error.message)),
        }
        harnesses.push(view);
    }
    merged.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    McpInventory {
        target,
        servers: merged
            .into_iter()
            .map(|(server, ids)| server.view(ids))
            .collect(),
        harnesses,
        warnings,
    }
}

/// Attaches (`enabled = true`) or detaches one server on one harness.
///
/// Attaching copies the server from `source_harness` (or the first harness that has it),
/// translating to the target's dialect host-side so env/header values never reach the
/// renderer. Both directions are idempotent. Only the one entry changes.
pub async fn toggle_harness_mcp(
    io: &dyn McpConfigIo,
    target: HarnessTargetKind,
    harness_id: &str,
    server_name: &str,
    enabled: bool,
    source_harness: Option<&str>,
) -> Result<McpInventory, SpiritError> {
    validate_server_name(server_name)?;
    let config = config_for(harness_id)?;
    let existing = io.read(config.rel_path).await?;

    if enabled {
        let already = match &existing {
            Some(text) => parse_servers(config, text)?
                .iter()
                .any(|s| s.name == server_name),
            None => false,
        };
        if !already {
            let server = find_source(io, server_name, source_harness, config.id).await?;
            let updated = apply_attach(config, existing.as_deref(), &server)?;
            io.write(config.rel_path, &updated).await?;
        }
    } else if let Some(text) = existing {
        if let Some(updated) = apply_detach(config, &text, server_name)? {
            io.write(config.rel_path, &updated).await?;
        }
    }
    Ok(list_harness_mcps(io, target).await)
}

async fn find_source(
    io: &dyn McpConfigIo,
    name: &str,
    preferred: Option<&str>,
    exclude: &str,
) -> Result<RawServer, SpiritError> {
    let preferred = preferred.map(config_for).transpose()?;
    let mut candidates: Vec<&HarnessConfig> = Vec::new();
    candidates.extend(preferred);
    candidates.extend(CONFIGS.iter().filter(|c| c.id != exclude));
    for config in candidates {
        if config.id == exclude {
            continue;
        }
        if let Some(text) = io.read(config.rel_path).await? {
            if let Ok(servers) = parse_servers(config, &text) {
                if let Some(server) = servers.into_iter().find(|s| s.name == name) {
                    return Ok(server);
                }
            }
        }
        if preferred.is_some_and(|p| p.id == config.id) && preferred.is_some() {
            // An explicit source that lacks the server is an error, not a fallback.
            return Err(SpiritError::not_found(&format!(
                "MCP server {name} on {}",
                config.label
            )));
        }
    }
    Err(SpiritError::not_found(&format!(
        "MCP server {name} on any harness"
    )))
}

fn apply_attach(
    config: &HarnessConfig,
    existing: Option<&str>,
    server: &RawServer,
) -> Result<String, SpiritError> {
    if config.dialect == Dialect::CodexToml {
        let mut text = codex_remove(existing.unwrap_or(""), &server.name);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&codex_render(server));
        return Ok(text);
    }
    let mut doc = parse_json_doc(existing.unwrap_or(""))?;
    let root = doc.as_object_mut().ok_or_else(|| {
        SpiritError::new(
            SpiritErrorCode::Parse,
            "the harness config is not a JSON object",
        )
    })?;
    let key = servers_key(config.dialect);
    let slot = root
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let servers = slot.as_object_mut().ok_or_else(|| {
        SpiritError::new(
            SpiritErrorCode::Parse,
            "the MCP section has an unexpected shape",
        )
    })?;
    servers.insert(
        server.name.clone(),
        render_json_entry(config.dialect, server),
    );
    serde_json::to_string_pretty(&doc)
        .map(|mut s| {
            s.push('\n');
            s
        })
        .map_err(|_| SpiritError::new(SpiritErrorCode::Internal, "could not serialize the config"))
}

/// Returns the new file text, or `None` when there is nothing to remove.
fn apply_detach(
    config: &HarnessConfig,
    text: &str,
    name: &str,
) -> Result<Option<String>, SpiritError> {
    if config.dialect == Dialect::CodexToml {
        let updated = codex_remove(text, name);
        return Ok((updated != text).then_some(updated));
    }
    let mut doc = parse_json_doc(text)?;
    let Some(servers) = doc
        .as_object_mut()
        .and_then(|root| root.get_mut(servers_key(config.dialect)))
        .and_then(Value::as_object_mut)
    else {
        return Ok(None);
    };
    if servers.shift_remove(name).is_none() {
        return Ok(None);
    }
    let mut out = serde_json::to_string_pretty(&doc).map_err(|_| {
        SpiritError::new(SpiritErrorCode::Internal, "could not serialize the config")
    })?;
    out.push('\n');
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemIo {
        files: Mutex<HashMap<String, String>>,
        writes: Mutex<usize>,
    }

    impl MemIo {
        fn with(files: &[(&str, &str)]) -> Self {
            let io = Self::default();
            for (path, text) in files {
                io.files
                    .lock()
                    .unwrap()
                    .insert((*path).to_owned(), (*text).to_owned());
            }
            io
        }
        fn get(&self, path: &str) -> Option<String> {
            self.files.lock().unwrap().get(path).cloned()
        }
    }

    #[async_trait]
    impl McpConfigIo for MemIo {
        async fn read(&self, rel_path: &str) -> Result<Option<String>, SpiritError> {
            Ok(self.get(rel_path))
        }
        async fn write(&self, rel_path: &str, content: &str) -> Result<(), SpiritError> {
            *self.writes.lock().unwrap() += 1;
            self.files
                .lock()
                .unwrap()
                .insert(rel_path.to_owned(), content.to_owned());
            Ok(())
        }
    }

    const OPENCODE: &str = ".config/opencode/opencode.json";
    const CLAUDE: &str = ".claude.json";
    const CODEX: &str = ".codex/config.toml";
    const ANTIGRAVITY: &str = ".gemini/antigravity/mcp_config.json";

    const CLAUDE_JSON: &str = r#"{
  "numStartups": 7,
  "theme": "dark",
  "mcpServers": {
    "github": {"type":"stdio","command":"npx","args":["-y","@mcp/github","--token=ghp_supersecretvalue"],"env":{"GITHUB_TOKEN":"ghp_supersecretvalue"}},
    "docs": {"type":"http","url":"https://user:pw@docs.example.com/mcp?api_key=sk-abc123","headers":{"Authorization":"Bearer sk-abc123"}}
  }
}"#;

    fn fixture() -> MemIo {
        MemIo::with(&[
            (
                OPENCODE,
                r#"{"model":"deepseek/chat","mcp":{"fs":{"type":"local","command":["mcp-fs","/tmp"],"enabled":true},"off":{"type":"local","command":["x"],"enabled":false}}}"#,
            ),
            (CLAUDE, CLAUDE_JSON),
            (
                CODEX,
                concat!(
                    "model = \"gpt-5\"\n\n[mcp_servers.context7]\ncommand = \"npx\"\nargs = [\"-y\", \"@upstash/context7-mcp\"]\n\n[mcp_servers.context7.",
                    "env",
                    "]\nAPI_KEY = \"sk-codex-secret\"\n\n[profiles.fast]\nmodel = \"o3\"\n"
                ),
            ),
        ])
    }

    #[tokio::test]
    async fn inventory_is_per_harness_and_secret_free() {
        let io = fixture();
        let inv = list_harness_mcps(&io, HarnessTargetKind::Local).await;
        assert!(inv.warnings.is_empty(), "{:?}", inv.warnings);
        let names: Vec<_> = inv.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["context7", "docs", "fs", "github"]);
        let by = |id: &str| inv.harnesses.iter().find(|h| h.harness_id == id).unwrap();
        assert_eq!(by("opencode").servers, vec!["fs"]); // disabled entry is not attached
        assert_eq!(by("claude-code").servers, vec!["github", "docs"]);
        assert_eq!(by("codex").servers, vec!["context7"]);
        assert!(!by("antigravity").config_present);
        let github = inv.servers.iter().find(|s| s.name == "github").unwrap();
        assert_eq!(github.transport, McpTransport::Stdio);
        let McpServerView { env_keys, .. } = github;
        assert_eq!(env_keys, &vec!["GITHUB_TOKEN"]);
        assert_eq!(github.enabled_harnesses, vec!["claude-code"]);
        let docs = inv.servers.iter().find(|s| s.name == "docs").unwrap();
        assert_eq!(
            docs.url.as_deref(),
            Some("https://docs.example.com/mcp?<redacted>")
        );
        assert_eq!(docs.header_keys, vec!["Authorization"]);
        let json = serde_json::to_string(&inv).unwrap();
        for secret in [
            "ghp_supersecretvalue",
            "sk-abc123",
            "sk-codex-secret",
            "user:pw",
            "Bearer",
        ] {
            assert!(!json.contains(secret), "{secret} leaked");
        }
    }

    #[tokio::test]
    async fn attach_translates_dialect_and_preserves_everything_else() {
        let io = fixture();
        let inv = toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "opencode",
            "github",
            true,
            Some("claude-code"),
        )
        .await
        .unwrap();
        let github = inv.servers.iter().find(|s| s.name == "github").unwrap();
        assert_eq!(github.enabled_harnesses, vec!["opencode", "claude-code"]);
        let doc: Value = serde_json::from_str(&io.get(OPENCODE).unwrap()).unwrap();
        assert_eq!(doc["model"], "deepseek/chat");
        assert_eq!(doc["mcp"]["fs"]["command"][0], "mcp-fs");
        assert_eq!(doc["mcp"]["off"]["enabled"], false);
        let entry = &doc["mcp"]["github"];
        assert_eq!(entry["type"], "local");
        assert_eq!(entry["command"][0], "npx");
        assert_eq!(entry["command"][3], "--token=ghp_supersecretvalue"); // copied host-side
        assert_eq!(entry["environment"]["GITHUB_TOKEN"], "ghp_supersecretvalue");
        // The source file is untouched.
        assert_eq!(io.get(CLAUDE).unwrap(), CLAUDE_JSON);
    }

    #[tokio::test]
    async fn attach_creates_a_missing_config_and_is_idempotent() {
        let io = fixture();
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "antigravity",
            "docs",
            true,
            None,
        )
        .await
        .unwrap();
        let doc: Value = serde_json::from_str(&io.get(ANTIGRAVITY).unwrap()).unwrap();
        assert_eq!(
            doc["mcpServers"]["docs"]["serverUrl"],
            "https://user:pw@docs.example.com/mcp?api_key=sk-abc123"
        );
        let writes = *io.writes.lock().unwrap();
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "antigravity",
            "docs",
            true,
            None,
        )
        .await
        .unwrap();
        assert_eq!(*io.writes.lock().unwrap(), writes);
    }

    #[tokio::test]
    async fn detach_removes_only_the_one_entry() {
        let io = fixture();
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "claude-code",
            "github",
            false,
            None,
        )
        .await
        .unwrap();
        let doc: Value = serde_json::from_str(&io.get(CLAUDE).unwrap()).unwrap();
        assert!(doc["mcpServers"].get("github").is_none());
        assert!(doc["mcpServers"].get("docs").is_some());
        assert_eq!(doc["numStartups"], 7);
        assert_eq!(doc["theme"], "dark");
        // Detaching something absent writes nothing.
        let writes = *io.writes.lock().unwrap();
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "claude-code",
            "github",
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(*io.writes.lock().unwrap(), writes);
    }

    #[tokio::test]
    async fn codex_toml_is_edited_as_text() {
        let io = fixture();
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "codex",
            "fs",
            true,
            Some("opencode"),
        )
        .await
        .unwrap();
        let text = io.get(CODEX).unwrap();
        assert!(text.starts_with("model = \"gpt-5\""));
        assert!(text.contains("[profiles.fast]\nmodel = \"o3\""));
        assert!(text.contains("[mcp_servers.fs]\ncommand = \"mcp-fs\"\nargs = [\"/tmp\"]"));
        assert!(text.contains(concat!("[mcp_servers.context7.", "env", "]")));
        toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "codex",
            "context7",
            false,
            None,
        )
        .await
        .unwrap();
        let text = io.get(CODEX).unwrap();
        assert!(!text.contains("context7") && !text.contains("sk-codex-secret"));
        assert!(text.contains("[profiles.fast]") && text.contains("[mcp_servers.fs]"));
        let inv = list_harness_mcps(&io, HarnessTargetKind::Local).await;
        let codex = inv
            .harnesses
            .iter()
            .find(|h| h.harness_id == "codex")
            .unwrap();
        assert_eq!(codex.servers, vec!["fs"]);
    }

    #[tokio::test]
    async fn an_unparsable_config_is_refused_and_left_alone() {
        let io = MemIo::with(&[
            (OPENCODE, "{ // jsonc comment\n \"mcp\": {} }"),
            (CLAUDE, CLAUDE_JSON),
        ]);
        let error = toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "opencode",
            "github",
            true,
            Some("claude-code"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, SpiritErrorCode::Parse);
        assert!(io.get(OPENCODE).unwrap().contains("jsonc comment"));
        assert_eq!(*io.writes.lock().unwrap(), 0);
        let inv = list_harness_mcps(&io, HarnessTargetKind::Local).await;
        assert!(inv.warnings.iter().any(|w| w.contains("OpenCode")));
    }

    #[tokio::test]
    async fn attach_errors_are_typed() {
        let io = fixture();
        let missing = toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "opencode",
            "nope",
            true,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(missing.code, SpiritErrorCode::NotFound);
        let bad_name = toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "opencode",
            "a b\n",
            true,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(bad_name.code, SpiritErrorCode::InvalidInput);
        let bad_harness =
            toggle_harness_mcp(&io, HarnessTargetKind::Local, "emacs", "fs", true, None)
                .await
                .unwrap_err();
        assert_eq!(bad_harness.code, SpiritErrorCode::InvalidInput);
        // An explicit source without the server does not silently fall back.
        let wrong_source = toggle_harness_mcp(
            &io,
            HarnessTargetKind::Local,
            "codex",
            "github",
            true,
            Some("opencode"),
        )
        .await
        .unwrap_err();
        assert_eq!(wrong_source.code, SpiritErrorCode::NotFound);
    }

    #[test]
    fn redaction_helpers() {
        assert_eq!(
            redact_url("https://a.b/c?x=1#f"),
            "https://a.b/c?<redacted>"
        );
        assert_eq!(redact_url("https://a.b/c"), "https://a.b/c");
        let args = redact_args(&[
            "--api-key".into(),
            "abc".into(),
            "PASSWORD=hunter2".into(),
            "ok".into(),
            "A".repeat(40),
        ]);
        assert_eq!(
            args,
            vec![
                "--api-key",
                "<redacted>",
                "PASSWORD=<redacted>",
                "ok",
                "<redacted>"
            ]
        );
    }
}
