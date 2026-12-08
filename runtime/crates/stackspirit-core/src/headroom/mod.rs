//! The managed Headroom (`headroom-ai`) context-compression sidecar (Phase 4).
//!
//! Headroom runs as a loopback proxy (`headroom proxy --mode cache`) installed with
//! `uv tool install headroom-ai`; it is never bundled inside the app. `--mode cache` keeps prior
//! turns byte-faithful so provider prompt-cache hits stay high, and the deterministic
//! compressors (`SmartCrusher` for JSON, `CodeCompressor` for AST code) are the default.
//!
//! Routing is **fail-open**: [`Headroom::route`] probes `/health` with a tight timeout and
//! returns `None` (go straight to the provider) when Headroom is disabled, not installed, down
//! or slow. Nothing in this module can make a chat or worker call fail or stall.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::deps::{CommandSpec, Deps};
use crate::error::CoreError;

/// The Headroom CLI installed by `uv tool install headroom-ai`.
pub const HEADROOM_BIN: &str = "headroom";
/// The PyPI package `headroom install` installs.
pub const HEADROOM_PACKAGE: &str = "headroom-ai";
/// Loopback host the proxy binds; never a public interface.
pub const HEADROOM_HOST: &str = "127.0.0.1";
/// Default proxy port.
pub const HEADROOM_DEFAULT_PORT: u16 = 8787;
/// The deterministic compressors enabled by default.
pub const DEFAULT_COMPRESSORS: [&str; 2] = ["SmartCrusher", "CodeCompressor"];

/// Health probe budget: tight on purpose so a down proxy never stalls a call.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

/// Persisted Headroom settings (`<home>/headroom/config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadroomConfig {
    /// Whether chat/worker traffic should try the proxy.
    pub enabled: bool,
    /// Loopback port.
    pub port: u16,
    /// Deterministic compressors.
    pub compressors: Vec<String>,
}

impl Default for HeadroomConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: HEADROOM_DEFAULT_PORT,
            compressors: DEFAULT_COMPRESSORS.iter().map(|c| (*c).to_owned()).collect(),
        }
    }
}

impl HeadroomConfig {
    /// The proxy argv: always `--mode cache`, loopback only.
    pub fn proxy_argv(&self) -> Vec<String> {
        vec![
            HEADROOM_BIN.to_owned(),
            "proxy".to_owned(),
            "--mode".to_owned(),
            "cache".to_owned(),
            "--host".to_owned(),
            HEADROOM_HOST.to_owned(),
            "--port".to_owned(),
            self.port.to_string(),
        ]
    }

    /// The base URL a compatible client points at.
    pub fn base_url(&self) -> String {
        format!("http://{HEADROOM_HOST}:{}", self.port)
    }
}

/// Live savings and cache-protection numbers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HeadroomStats {
    /// Tokens removed from prompts so far.
    pub tokens_saved: u64,
    /// `compressed / original` (1.0 means no compression); `None` before any traffic.
    pub compression_ratio: Option<f64>,
}

/// `stackspirit --json headroom status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeadroomStatus {
    /// Whether the user enabled routing.
    pub enabled: bool,
    /// `headroom` runs on this machine.
    pub installed: bool,
    /// Installed version line.
    pub version: Option<String>,
    /// The proxy answered `/health` within [`PROBE_TIMEOUT`].
    pub healthy: bool,
    /// `cache`: prior turns stay byte-faithful.
    pub mode: String,
    /// Loopback port.
    pub port: u16,
    /// Active deterministic compressors.
    pub compressors: Vec<String>,
    /// Tokens saved.
    pub tokens_saved: u64,
    /// Compression ratio.
    pub compression_ratio: Option<f64>,
    /// True only when provider traffic is actually being routed through the proxy.
    /// Stays `false` while no caller uses [`Headroom::route`] (see [`ROUTE_WIRED`]), even
    /// when the sidecar is enabled, installed and healthy.
    pub routing: bool,
}

/// Whether any provider-call path consults [`Headroom::route`] today. A separate job flips
/// this to `true` when it wires a caller; until then `routing` is always `false`.
pub const ROUTE_WIRED: bool = false;

/// Fail-open decision: the proxy base URL only when enabled and healthy, else bypass.
fn route_decision(config: &HeadroomConfig, healthy: bool) -> Option<String> {
    (config.enabled && healthy).then(|| config.base_url())
}

/// Assembles the status; `routing` reflects actual routed traffic, not mere readiness.
fn build_status(
    config: &HeadroomConfig,
    version: Option<String>,
    healthy: bool,
    stats: HeadroomStats,
) -> HeadroomStatus {
    HeadroomStatus {
        enabled: config.enabled,
        installed: version.is_some(),
        version,
        healthy,
        mode: "cache".to_owned(),
        port: config.port,
        compressors: config.compressors.clone(),
        tokens_saved: stats.tokens_saved,
        compression_ratio: stats.compression_ratio,
        routing: ROUTE_WIRED && route_decision(config, healthy).is_some(),
    }
}

/// Parses a Headroom `/stats` document leniently (flat or nested field names).
pub fn parse_stats(bytes: &[u8]) -> HeadroomStats {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return HeadroomStats::default();
    };
    let find = |keys: &[&str]| -> Option<&Value> {
        for key in keys {
            if let Some(found) = value.get(*key) {
                return Some(found);
            }
        }
        for section in ["tokens", "savings", "summary"] {
            for key in keys {
                if let Some(found) = value.get(section).and_then(|s| s.get(*key)) {
                    return Some(found);
                }
            }
        }
        None
    };
    let saved = find(&["tokens_saved", "saved", "total_tokens_saved"])
        .and_then(Value::as_f64)
        .filter(|n| *n >= 0.0)
        .map_or(0, |n| n as u64);
    let ratio = find(&["compression_ratio", "ratio"])
        .and_then(Value::as_f64)
        .filter(|r| r.is_finite() && *r >= 0.0);
    HeadroomStats {
        tokens_saved: saved,
        compression_ratio: ratio,
    }
}

/// Minimal loopback HTTP GET with hard connect/read timeouts; `None` on any failure.
pub fn http_get(port: u16, path: &str, timeout: Duration) -> Option<(u16, Vec<u8>)> {
    let addr: SocketAddr = format!("{HEADROOM_HOST}:{port}").parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!("GET {path} HTTP/1.0\r\nHost: {HEADROOM_HOST}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 1024 * 1024 {
                    break;
                }
            }
            Err(_) => {
                // A read timeout after a partial answer counts as slow: fail open.
                return None;
            }
        }
    }
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head.lines().next()?.split_whitespace().nth(1)?.parse().ok()?;
    Some((status, raw[split + 4..].to_vec()))
}

/// Probes `/health`: true only for a 2xx answer inside `timeout`.
pub fn probe_health(port: u16, timeout: Duration) -> bool {
    matches!(http_get(port, "/health", timeout), Some((code, _)) if (200..300).contains(&code))
}

/// Headroom control for one home.
pub struct Headroom<'a> {
    deps: &'a Deps,
    env: crate::brain::sidecar::ToolEnv,
}

impl<'a> Headroom<'a> {
    /// Builds a handle.
    pub fn new(deps: &'a Deps) -> Self {
        Self {
            deps,
            env: crate::brain::sidecar::ToolEnv::from_env(),
        }
    }

    /// Builds a handle that resolves tools against `home` instead of `$HOME`.
    pub fn with_home(deps: &'a Deps, home: PathBuf) -> Self {
        Self {
            deps,
            env: crate::brain::sidecar::ToolEnv::hermetic(home),
        }
    }

    fn config_path(&self) -> PathBuf {
        self.deps.paths.root().join("headroom").join("config.json")
    }

    /// Reads the config (defaults when absent or unreadable).
    pub fn config(&self) -> HeadroomConfig {
        std::fs::read(self.config_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, config: &HeadroomConfig) -> Result<(), CoreError> {
        let path = self.config_path();
        let io = |source| CoreError::Io {
            path: path.display().to_string(),
            source,
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let text = serde_json::to_vec_pretty(config).map_err(|e| CoreError::Command(e.to_string()))?;
        std::fs::write(&path, text).map_err(io)
    }

    fn version(&self) -> Option<String> {
        crate::brain::sidecar::probe_version(self.deps, HEADROOM_BIN, &self.env)
    }

    /// Fail-open routing decision: the proxy base URL, or `None` to bypass to the provider.
    pub fn route(&self, probe: Duration) -> Option<String> {
        let config = self.config();
        if !config.enabled {
            return None;
        }
        route_decision(&config, probe_health(config.port, probe))
    }

    /// `headroom status`.
    pub fn status(&self) -> HeadroomStatus {
        let config = self.config();
        let version = self.version();
        let healthy = probe_health(config.port, PROBE_TIMEOUT);
        let stats = if healthy {
            http_get(config.port, "/stats", PROBE_TIMEOUT)
                .filter(|(code, _)| (200..300).contains(code))
                .map(|(_, body)| parse_stats(&body))
                .unwrap_or_default()
        } else {
            HeadroomStats::default()
        };
        build_status(&config, version, healthy, stats)
    }

    /// `headroom install`: `uv tool install headroom-ai` (idempotent).
    pub fn install(&self) -> Result<HeadroomStatus, CoreError> {
        use crate::brain::sidecar::{ensure_uv, locate_tool};
        let home = &self.env;
        ensure_uv(self.deps, home).map_err(CoreError::Command)?;
        let run = |argv: Vec<String>, timeout| {
            self.deps.cmd.run(&CommandSpec {
                shell: None,
                argv,
                cwd: None,
                env: Vec::new(),
                timeout,
            })
        };
        let out = run(
            vec![
                locate_tool("uv", home),
                "tool".to_owned(),
                "install".to_owned(),
                HEADROOM_PACKAGE.to_owned(),
            ],
            INSTALL_TIMEOUT,
        )?;
        if out.timed_out || out.exit_code != Some(0) {
            return Err(CoreError::Command(format!(
                "uv tool install {HEADROOM_PACKAGE} failed: {}",
                out.tail_lines(3)
            )));
        }
        Ok(self.status())
    }

    /// `headroom enable`: persists the flag and starts the proxy when installed and not up.
    /// A start failure never errors: routing simply bypasses until the proxy is healthy.
    pub fn enable(&self) -> Result<HeadroomStatus, CoreError> {
        let mut config = self.config();
        config.enabled = true;
        self.save(&config)?;
        if self.version().is_some() && !probe_health(config.port, PROBE_TIMEOUT) {
            let argv = config.proxy_argv();
            let program = crate::brain::sidecar::locate_tool(&argv[0], &self.env);
            let _ = Command::new(program)
                .args(&argv[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            // Give the proxy a short moment; status stays honest either way.
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(250));
                if probe_health(config.port, PROBE_TIMEOUT) {
                    break;
                }
            }
        }
        Ok(self.status())
    }

    /// `headroom disable`: stops routing (the proxy process is left to the user).
    pub fn disable(&self) -> Result<HeadroomStatus, CoreError> {
        let mut config = self.config();
        config.enabled = false;
        self.save(&config)?;
        Ok(self.status())
    }

    /// `headroom stats`.
    pub fn stats(&self) -> HeadroomStatus {
        self.status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn proxy_argv_uses_cache_mode_on_loopback() {
        let argv = HeadroomConfig::default().proxy_argv();
        assert_eq!(&argv[..4], ["headroom", "proxy", "--mode", "cache"]);
        assert!(argv.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
        assert!(argv.windows(2).any(|w| w == ["--port", "8787"]));
        assert_eq!(
            HeadroomConfig::default().compressors,
            ["SmartCrusher", "CodeCompressor"]
        );
    }

    #[test]
    fn stats_parse_flat_nested_and_garbage() {
        let flat = parse_stats(br#"{"tokens_saved": 1200, "compression_ratio": 0.62}"#);
        assert_eq!(flat.tokens_saved, 1200);
        assert_eq!(flat.compression_ratio, Some(0.62));
        let nested = parse_stats(br#"{"tokens":{"saved": 5}, "summary":{"ratio": 0.5}}"#);
        assert_eq!((nested.tokens_saved, nested.compression_ratio), (5, Some(0.5)));
        assert_eq!(parse_stats(b"not json"), HeadroomStats::default());
    }

    #[test]
    fn unreachable_sidecar_probe_fails_open_fast() {
        // Bind then drop to get a port nothing listens on.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let start = std::time::Instant::now();
        assert!(!probe_health(port, PROBE_TIMEOUT));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn slow_sidecar_probe_fails_open() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Accepts but never answers.
        let _hold = std::thread::spawn(move || {
            let _conn = listener.accept();
            std::thread::sleep(Duration::from_secs(2));
        });
        let start = std::time::Instant::now();
        assert!(!probe_health(port, Duration::from_millis(150)));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn healthy_sidecar_probe_and_stats_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let _srv = std::thread::spawn(move || {
            for conn in listener.incoming().take(2) {
                let mut conn = conn.unwrap();
                let mut buf = [0u8; 512];
                let n = conn.read(&mut buf).unwrap();
                let body = if String::from_utf8_lossy(&buf[..n]).contains("/stats") {
                    r#"{"tokens_saved":42,"compression_ratio":0.4}"#
                } else {
                    "ok"
                };
                let _ = write!(conn, "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            }
        });
        assert!(probe_health(port, Duration::from_secs(2)));
        let (_, body) = http_get(port, "/stats", Duration::from_secs(2)).unwrap();
        assert_eq!(parse_stats(&body).tokens_saved, 42);
    }

    fn cfg(enabled: bool) -> HeadroomConfig {
        HeadroomConfig {
            enabled,
            ..HeadroomConfig::default()
        }
    }

    fn stats() -> HeadroomStats {
        HeadroomStats {
            tokens_saved: 7,
            compression_ratio: Some(0.5),
        }
    }

    #[test]
    fn status_disabled_is_not_routing() {
        let s = build_status(&cfg(false), Some("1.0".into()), true, stats());
        assert!(!s.enabled && !s.routing);
    }

    #[test]
    fn status_enabled_but_unhealthy_is_not_routing() {
        let s = build_status(&cfg(true), Some("1.0".into()), false, HeadroomStats::default());
        assert!(s.enabled && !s.healthy && !s.routing);
    }

    #[test]
    fn status_enabled_healthy_but_not_wired_is_not_routing() {
        let s = build_status(&cfg(true), Some("1.0".into()), true, stats());
        assert!(s.enabled && s.installed && s.healthy);
        assert!(!s.routing);
        // Other fields stay unchanged.
        assert_eq!((s.tokens_saved, s.compression_ratio), (7, Some(0.5)));
        assert_eq!(s.mode, "cache");
    }

    #[test]
    fn route_decision_fails_open() {
        assert_eq!(route_decision(&cfg(true), false), None);
        assert_eq!(route_decision(&cfg(false), true), None);
        assert_eq!(
            route_decision(&cfg(true), true),
            Some(HeadroomConfig::default().base_url())
        );
    }
}
