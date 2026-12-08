//! The managed Hindsight sidecar (`hindsight-embed`, embedded `pg0`, no Docker).
//!
//! Every call goes through the injected [`CommandRunner`](crate::deps::CommandRunner), so tests
//! use a fake and the home needs nothing but `uv`. A missing binary, a non-zero exit or a
//! timeout is a [`SidecarError`] the [`Brain`](super::Brain) turns into the fail-open path.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use super::BrainScope;
use crate::deps::{CommandSpec, Deps};

/// The Hindsight embedded CLI (installed with `uv tool install hindsight-embed`).
pub const HINDSIGHT_BIN: &str = "hindsight-embed";

/// The Hindsight CLI that `hindsight-embed memory ...` forwards to (`uv tool install hindsight-cli`).
pub const HINDSIGHT_CLI_BIN: &str = "hindsight";

/// The PyPI package that provides [`HINDSIGHT_CLI_BIN`].
pub const HINDSIGHT_CLI_PACKAGE: &str = "hindsight-cli";

/// The `uv` package manager that installs and isolates Hindsight.
pub const UV_BIN: &str = "uv";

/// The PyPI package `stackspirit brain install` installs.
pub const HINDSIGHT_PACKAGE: &str = "hindsight-embed";

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

/// The official `uv` installer, run through `sh -c` when `uv` is missing.
pub const UV_INSTALL_SHELL: &str = "curl -LsSf https://astral.sh/uv/install.sh | sh";

/// Directories searched in addition to `PATH`: non-login SSH shells often omit them.
pub fn extra_bin_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs
}

/// The home directory from `$HOME`.
pub fn env_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Finds `name` in `path_var` entries first, then [`extra_bin_dirs`]; the absolute path when
/// found. A `name` containing a path separator is returned unchanged.
pub fn find_tool(name: &str, path_var: Option<OsString>, home: Option<&Path>) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    let mut dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(extra_bin_dirs(home));
    dirs.into_iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// Where tools are looked up: a home directory plus a `PATH` value.
#[derive(Debug, Clone)]
pub struct ToolEnv {
    /// Home directory whose `.local/bin` and `.cargo/bin` are searched.
    pub home: Option<PathBuf>,
    /// The `PATH` value searched first.
    pub path: Option<OsString>,
}

impl ToolEnv {
    /// The process environment (`$HOME`, `$PATH`).
    pub fn from_env() -> Self {
        Self {
            home: env_home(),
            path: std::env::var_os("PATH"),
        }
    }

    /// A hermetic environment: `home` only, no `PATH`.
    pub fn hermetic(home: PathBuf) -> Self {
        Self {
            home: Some(home),
            path: None,
        }
    }
}

/// The program to execute for `name`: its absolute path when found, else `name` unchanged
/// (so a genuinely missing tool still fails with a plain "not found").
pub fn locate_tool(name: &str, env: &ToolEnv) -> String {
    find_tool(name, env.path.clone(), env.home.as_deref())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_owned())
}

fn run_spec(deps: &Deps, spec: &CommandSpec) -> Option<crate::deps::CommandOutput> {
    deps.cmd.run(spec).ok()
}

/// Probes `program` with `--version`, then `--help` when `--version` is unsupported; returns
/// the first non-empty output line.
pub fn probe_version(deps: &Deps, program: &str, env: &ToolEnv) -> Option<String> {
    let program = locate_tool(program, env);
    for flag in ["--version", "--help"] {
        let output = run_spec(
            deps,
            &CommandSpec {
                shell: None,
                argv: vec![program.clone(), flag.to_owned()],
                cwd: None,
                env: Vec::new(),
                timeout: PROBE_TIMEOUT,
            },
        );
        if let Some(output) = output
            && !output.timed_out
            && output.exit_code == Some(0)
        {
            let text = String::from_utf8_lossy(&output.output);
            let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
            return Some(line.to_owned());
        }
    }
    None
}

/// Makes sure `uv` runs: probes it (PATH plus the extra bin dirs) and, when absent, bootstraps
/// it with the official installer. Returns the error text on failure.
pub fn ensure_uv(deps: &Deps, env: &ToolEnv) -> Result<(), String> {
    if probe_version(deps, UV_BIN, env).is_some() {
        return Ok(());
    }
    let output = run_spec(
        deps,
        &CommandSpec {
            shell: Some(UV_INSTALL_SHELL.to_owned()),
            argv: Vec::new(),
            cwd: None,
            env: Vec::new(),
            timeout: INSTALL_TIMEOUT,
        },
    );
    match output {
        Some(o) if !o.timed_out && o.exit_code == Some(0) => {}
        Some(o) => {
            return Err(format!(
                "`uv` is not installed and the automatic install failed: {}",
                o.tail_lines(3)
            ));
        }
        None => return Err("`uv` is not installed and the automatic install could not run".to_owned()),
    }
    if probe_version(deps, UV_BIN, env).is_some() {
        Ok(())
    } else {
        Err("installed uv but it is still not found; add $HOME/.local/bin to PATH".to_owned())
    }
}

/// Asks `uv tool dir --bin` where tool binaries live.
pub fn uv_tool_bin_dir(deps: &Deps, env: &ToolEnv) -> Option<PathBuf> {
    let output = run_spec(
        deps,
        &CommandSpec {
            shell: None,
            argv: vec![
                locate_tool(UV_BIN, env),
                "tool".to_owned(),
                "dir".to_owned(),
                "--bin".to_owned(),
            ],
            cwd: None,
            env: Vec::new(),
            timeout: PROBE_TIMEOUT,
        },
    )?;
    if output.timed_out || output.exit_code != Some(0) {
        return None;
    }
    let text = String::from_utf8_lossy(&output.output);
    text.lines().map(str::trim).find(|l| !l.is_empty()).map(PathBuf::from)
}

/// Strips ANSI escape sequences and box-drawing noise from captured tool output and collapses
/// whitespace, so a rich-formatted error box becomes one readable line.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' || (n == '\u{1b}' && chars.peek() == Some(&'\\')) {
                            if n != '\u{7}' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        if ('\u{2500}'..='\u{257f}').contains(&c) || c.is_control() && !c.is_whitespace() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether Hindsight can serve calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HindsightState {
    /// `hindsight-embed` runs; `version` is its first output line.
    Installed {
        /// Reported version text.
        version: String,
    },
    /// The binary is missing or does not run: recall falls back to the local index.
    NotInstalled,
}

impl HindsightState {
    /// True when the sidecar is usable.
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed { .. })
    }
}

/// Why a sidecar call failed (the caller falls back, never aborts).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SidecarError(pub String);

/// Hindsight calls for one home.
pub struct Sidecar<'a> {
    deps: &'a Deps,
    env: ToolEnv,
}

impl<'a> Sidecar<'a> {
    /// Builds a sidecar handle.
    pub fn new(deps: &'a Deps) -> Self {
        Self {
            deps,
            env: ToolEnv::from_env(),
        }
    }

    /// Builds a sidecar handle that resolves tools against `home` instead of `$HOME`.
    pub fn with_home(deps: &'a Deps, home: PathBuf) -> Self {
        Self {
            deps,
            env: ToolEnv::hermetic(home),
        }
    }

    fn run(&self, mut argv: Vec<String>, timeout: Duration) -> Result<String, SidecarError> {
        let program = argv.first().cloned().unwrap_or_default();
        if let Some(first) = argv.first_mut() {
            *first = locate_tool(first, &self.env);
        }
        let output = self
            .deps
            .cmd
            .run(&CommandSpec {
                shell: None,
                argv,
                cwd: None,
                env: Vec::new(),
                timeout,
            })
            .map_err(|error| SidecarError(format!("{program}: {error}")))?;
        let text = String::from_utf8_lossy(&output.output).into_owned();
        if output.timed_out {
            return Err(SidecarError(format!("{program} timed out")));
        }
        if output.exit_code != Some(0) {
            return Err(SidecarError(format!(
                "{program} exited {:?}: {}",
                output.exit_code,
                crate::brain::hot::clip_bytes(strip_ansi(&text).trim(), 300)
            )));
        }
        Ok(text)
    }

    /// Probes the sidecar (`--version`, falling back to `--help`).
    pub fn state(&self) -> HindsightState {
        match probe_version(self.deps, HINDSIGHT_BIN, &self.env) {
            Some(version) => HindsightState::Installed { version },
            None => HindsightState::NotInstalled,
        }
    }

    /// Whether the `hindsight` CLI (`hindsight-cli`) that `hindsight-embed memory ...` forwards
    /// to is available.
    pub fn cli_available(&self) -> bool {
        probe_version(self.deps, HINDSIGHT_CLI_BIN, &self.env).is_some()
    }

    /// Whether an active Hindsight profile (LLM provider) is configured: the provider env var,
    /// a config/profile file under `~/.hindsight`, or a non-empty `hindsight-embed profile list`.
    pub fn profile_configured(&self) -> bool {
        let env_set = ["HINDSIGHT_API_LLM_PROVIDER", "HINDSIGHT_EMBED_LLM_PROVIDER"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
        if env_set {
            return true;
        }
        if let Some(home) = &self.env.home {
            let dir = home.join(".hindsight");
            if dir.join("embed").is_file() || dir.join("config.env").is_file() {
                return true;
            }
            if std::fs::read_dir(dir.join("profiles"))
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false)
            {
                return true;
            }
        }
        match self.run(
            vec![HINDSIGHT_BIN.to_owned(), "profile".to_owned(), "list".to_owned()],
            PROBE_TIMEOUT,
        ) {
            Ok(text) => {
                let lower = strip_ansi(&text).to_ascii_lowercase();
                !lower.is_empty()
                    && !["no profile", "no active", "not configured", "none"]
                        .iter()
                        .any(|needle| lower.contains(needle))
            }
            Err(_) => false,
        }
    }

    /// Checks that `memory retain|recall|reflect` can work: `hindsight-embed`, the `hindsight`
    /// CLI and an active profile. The error is a clear, actionable one-liner.
    pub fn ready(&self) -> Result<(), SidecarError> {
        if !self.state().is_installed() {
            return Err(SidecarError(
                "hindsight is not installed (run `stackspirit brain install`)".to_owned(),
            ));
        }
        if !self.cli_available() {
            return Err(SidecarError(
                "the `hindsight` CLI (hindsight-cli) is missing: run `stackspirit brain install`".to_owned(),
            ));
        }
        if !self.profile_configured() {
            return Err(SidecarError(
                "no Hindsight profile is configured: run `hindsight-embed configure` to set an LLM provider, then retry"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Installs `hindsight-embed` and `hindsight-cli` with `uv tool install` (idempotent),
    /// bootstrapping `uv` first when it is missing; returns the new state.
    pub fn install(&self) -> Result<HindsightState, SidecarError> {
        ensure_uv(self.deps, &self.env).map_err(SidecarError)?;
        for package in [HINDSIGHT_PACKAGE, HINDSIGHT_CLI_PACKAGE] {
            self.run(
                vec![
                    UV_BIN.to_owned(),
                    "tool".to_owned(),
                    "install".to_owned(),
                    package.to_owned(),
                ],
                INSTALL_TIMEOUT,
            )?;
        }
        if let state @ HindsightState::Installed { .. } = self.state() {
            return Ok(state);
        }
        if let Some(dir) = uv_tool_bin_dir(self.deps, &self.env) {
            let path = dir.join(HINDSIGHT_BIN).to_string_lossy().into_owned();
            if let Some(version) = probe_version(self.deps, &path, &self.env) {
                return Ok(HindsightState::Installed { version });
            }
        }
        Err(SidecarError(
            "uv installed hindsight-embed but it was not found; add `uv tool dir --bin` to PATH".to_owned(),
        ))
    }

    /// Retains `content` into the scope's bank.
    pub fn retain(&self, scope: &BrainScope, content: &str) -> Result<(), SidecarError> {
        self.run(
            vec![
                HINDSIGHT_BIN.to_owned(),
                "memory".to_owned(),
                "retain".to_owned(),
                scope.bank(),
                content.to_owned(),
            ],
            CALL_TIMEOUT,
        )
        .map(|_| ())
    }

    /// Recalls memories; returns the raw output lines (JSON or text).
    pub fn recall(&self, scope: &BrainScope, query: &str, limit: usize) -> Result<Vec<String>, SidecarError> {
        let text = self.run(
            vec![
                HINDSIGHT_BIN.to_owned(),
                "memory".to_owned(),
                "recall".to_owned(),
                scope.bank(),
                query.to_owned(),
            ],
            CALL_TIMEOUT,
        )?;
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(limit)
            .map(str::to_owned)
            .collect())
    }

    /// Reflects the bank into its standing mental model; returns the model text.
    pub fn reflect(&self, scope: &BrainScope) -> Result<String, SidecarError> {
        self.run(
            vec![
                HINDSIGHT_BIN.to_owned(),
                "memory".to_owned(),
                "reflect".to_owned(),
                scope.bank(),
                "Summarize the standing mental model: stable facts, locked decisions, open risks and recent outcomes."
                    .to_owned(),
            ],
            INSTALL_TIMEOUT,
        )
    }
}

/// Where Hindsight keeps its data (informational for `brain status`).
pub fn data_dir_hint() -> Option<PathBuf> {
    env_home().map(|home| home.join(".hindsight"))
}
