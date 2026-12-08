//! Local process specs and POSIX remote-command quoting.
//!
//! Local programs are always spawned from an argv array; there is no local shell.
//! The remote command is one string built by single-quoting every argument. User text
//! can therefore contain spaces or quotes without splitting or injecting a command.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::SpiritError;

/// Default cap for one JSON document.
pub const OUTPUT_CAP_BYTES: usize = 16 * 1024 * 1024;
/// Default cap for captured stderr.
pub const STDERR_CAP_BYTES: usize = 64 * 1024;
/// Timeout for read commands.
pub const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// Timeout for write commands.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for the initial snapshot.
pub const INITIAL_TIMEOUT: Duration = Duration::from_secs(60);

/// One local process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// Program to execute, resolved by the OS (never a shell string).
    pub program: String,
    /// Argument array.
    pub args: Vec<String>,
    /// Bytes written to stdin, when any.
    pub stdin: Option<Vec<u8>>,
    /// Extra environment variables for the child only.
    ///
    /// Values are never rendered in an error and must never hold secret material
    /// that is not already required by the child. The SSH askpass flow uses this
    /// for the helper *path* only.
    pub env: Vec<(String, String)>,
    /// Deadline for the whole process.
    pub timeout: Duration,
    /// Maximum stdout bytes before the call fails with `output_too_large`.
    pub output_cap: usize,
}

impl CommandSpec {
    /// Builds a command with the default read timeout and output cap.
    #[must_use]
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            stdin: None,
            env: Vec::new(),
            timeout: READ_TIMEOUT,
            output_cap: OUTPUT_CAP_BYTES,
        }
    }

    /// Adds one environment variable for the child process.
    #[must_use]
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let Self { env, .. } = &mut self;
        env.push((key.into(), value.into()));
        self
    }

    /// Replaces the timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Replaces the stdout cap.
    #[must_use]
    pub fn with_output_cap(mut self, cap: usize) -> Self {
        self.output_cap = cap;
        self
    }

    /// Supplies stdin bytes.
    #[must_use]
    pub fn with_stdin(mut self, stdin: Vec<u8>) -> Self {
        self.stdin = Some(stdin);
        self
    }
}

/// The captured result of one local process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit status. `-1` means the process was killed by a signal we did not decode.
    pub status: i32,
    /// Raw stdout bytes.
    pub stdout: Vec<u8>,
    /// Raw stderr bytes, bounded and never trusted.
    pub stderr: Vec<u8>,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
    /// True when stderr exceeded the capture cap and was cut.
    pub stderr_truncated: bool,
}

impl CommandOutput {
    /// Builds a successful result.
    #[must_use]
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 0,
            stdout: stdout.into(),
            stderr: Vec::new(),
            duration_ms: 0,
            stderr_truncated: false,
        }
    }

    /// Builds a failed result.
    #[must_use]
    pub fn fail(status: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            stdout: Vec::new(),
            stderr: stderr.into(),
            duration_ms: 0,
            stderr_truncated: false,
        }
    }

    /// Returns true for exit status zero.
    #[must_use]
    pub const fn success(&self) -> bool {
        self.status == 0
    }

    /// Returns stdout as lossy UTF-8.
    #[must_use]
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Returns stderr as lossy UTF-8, redacted for display.
    #[must_use]
    pub fn stderr_text(&self) -> String {
        crate::error::redact(&String::from_utf8_lossy(&self.stderr))
    }
}

/// Quotes one argument for a POSIX shell: wraps it in single quotes and escapes every
/// embedded quote. NUL, newline and carriage return are rejected because they cannot be
/// represented safely in a single SSH remote-command string.
pub fn quote_arg(arg: &str) -> Result<String, SpiritError> {
    if arg.contains('\u{0}') || arg.contains('\n') || arg.contains('\r') {
        return Err(SpiritError::invalid_input(
            "remote argument",
            "must not contain NUL, newline or carriage return",
        ));
    }
    Ok(format!("'{}'", arg.replace('\'', "'\\''")))
}

/// Builds the remote command by single-quoting every argv element and joining with a
/// single space. There is no pipeline, `;`, `&&`, or redirection.
pub fn remote_command(argv: &[String]) -> Result<String, SpiritError> {
    let mut parts = Vec::with_capacity(argv.len());
    for arg in argv {
        parts.push(quote_arg(arg)?);
    }
    Ok(parts.join(" "))
}

/// Preferred engine binary name.
pub const ENGINE_BINARY: &str = "stackspirit";
/// Preferred project config file name.
pub const ENGINE_CONFIG_FILE: &str = "stackspirit.toml";
/// Preferred home environment variable.
pub const ENGINE_HOME_ENV: &str = "STACKSPIRIT_HOME";

/// Returns the engine home from an environment lookup (`STACKSPIRIT_HOME`).
/// Empty values are ignored.
pub fn engine_home_from_env(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    get(ENGINE_HOME_ENV).filter(|value| !value.is_empty())
}

/// Environment variable that pins the engine to one absolute path.
pub const ENGINE_PATH_ENV: &str = "STACKSPIRIT_ENGINE";

/// Directories searched after the process `PATH`, in order. `~/.local/bin` comes first
/// and is expanded from the home directory.
const KNOWN_ENGINE_DIRS: [&str; 4] = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];

/// The engine binary was not found; lists the directories that were tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineNotFound {
    /// Directories searched, in order (no secrets, no tokens).
    pub tried: Vec<PathBuf>,
    /// Why `STACKSPIRIT_ENGINE` was not used, when it was set.
    pub override_problem: Option<String>,
}

impl std::fmt::Display for EngineNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the StackSpirit command was not found")?;
        if let Some(problem) = &self.override_problem {
            write!(f, "; {ENGINE_PATH_ENV} {problem}")?;
        }
        let dirs: Vec<String> = self.tried.iter().map(|d| d.display().to_string()).collect();
        write!(f, " (looked in {})", dirs.join(", "))
    }
}

impl std::error::Error for EngineNotFound {}

/// Inputs for locating the engine binary; explicit so tests need no process state.
#[derive(Debug, Clone, Default)]
pub struct EngineSearch {
    /// Value of `STACKSPIRIT_ENGINE`, when set.
    pub engine_override: Option<String>,
    /// The `PATH` to search first.
    pub path_env: Option<String>,
    /// The user's home directory, for `~/.local/bin`.
    pub home: Option<PathBuf>,
    /// Search only `path_env`: no override, home or known install directories. Used when a
    /// caller pins the child `PATH` explicitly (hermetic tests).
    pub path_only: bool,
}

impl EngineSearch {
    /// Reads the override and home from the process environment, with an explicit `PATH`.
    #[must_use]
    pub fn from_process(path_env: Option<&str>) -> Self {
        Self {
            engine_override: std::env::var("STACKSPIRIT_ENGINE")
                .ok()
                .filter(|v| !v.is_empty()),
            path_env: path_env.map(str::to_owned),
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from),
            path_only: false,
        }
    }

    /// A search restricted to the given `PATH` value.
    #[must_use]
    pub fn only_path(path_env: &str) -> Self {
        Self {
            engine_override: None,
            path_env: Some(path_env.to_owned()),
            home: None,
            path_only: true,
        }
    }

    /// Finds the engine as an absolute path, independent of the child `PATH`.
    ///
    /// Order: `STACKSPIRIT_ENGINE` (absolute only), the supplied `PATH`, then the known
    /// install directories, each for the `stackspirit` name.
    ///
    /// # Errors
    /// Returns [`EngineNotFound`] listing every directory tried.
    pub fn resolve(&self) -> Result<PathBuf, EngineNotFound> {
        let mut override_problem = None;
        if let Some(value) = self.engine_override.as_deref().filter(|_| !self.path_only) {
            let candidate = PathBuf::from(value);
            if !candidate.is_absolute() {
                override_problem = Some("must be an absolute path and was ignored".to_owned());
            } else if is_executable_file(&candidate) {
                return Ok(candidate);
            } else {
                override_problem =
                    Some("does not point at an executable and was ignored".to_owned());
            }
        }
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(path) = self.path_env.as_deref() {
            dirs.extend(std::env::split_paths(path).filter(|d| d.is_absolute()));
        }
        if !self.path_only {
            if let Some(home) = &self.home {
                dirs.push(home.join(".local").join("bin"));
            }
            dirs.extend(KNOWN_ENGINE_DIRS.iter().map(PathBuf::from));
        }
        let mut seen: Vec<PathBuf> = Vec::new();
        dirs.retain(|d| {
            if seen.contains(d) {
                false
            } else {
                seen.push(d.clone());
                true
            }
        });
        for dir in &dirs {
            let candidate = dir.join(ENGINE_BINARY);
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
        Err(EngineNotFound {
            tried: dirs,
            override_problem,
        })
    }
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && is_executable(&meta))
}

/// Resolves the local engine to an absolute path, or `None` when it is not installed.
#[must_use]
pub fn resolve_local_engine_path(path_env: Option<&str>) -> Option<PathBuf> {
    EngineSearch::from_process(path_env).resolve().ok()
}

/// Resolves the local engine to an absolute path with a typed not-found error.
///
/// # Errors
/// Returns [`EngineNotFound`] listing the directories tried.
pub fn require_local_engine_path(path_env: Option<&str>) -> Result<PathBuf, EngineNotFound> {
    EngineSearch::from_process(path_env).resolve()
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Resolves the local engine program for a spawn: the absolute path when found, otherwise
/// the bare `stackspirit` name so the spawn fails with a clear "not installed" error.
#[must_use]
pub fn local_engine_binary() -> String {
    let path = std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned());
    resolve_local_engine_path(path.as_deref()).map_or_else(
        || ENGINE_BINARY.to_owned(),
        |found| found.display().to_string(),
    )
}

/// Resolves the engine home directory from the process environment
/// (`STACKSPIRIT_HOME`).
#[must_use]
pub fn engine_home_from_process_env() -> Option<String> {
    engine_home_from_env(|key| std::env::var(key).ok())
}

/// Returns the engine program to run on `destination`.
#[must_use]
pub fn engine_binary_for(_destination: &str) -> &'static str {
    ENGINE_BINARY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_argument_is_quoted() {
        assert_eq!(quote_arg("").unwrap(), "''");
    }

    #[test]
    fn embedded_quote_is_escaped() {
        assert_eq!(quote_arg("a'b").unwrap(), "'a'\\''b'");
    }

    #[test]
    fn newline_is_rejected() {
        assert!(quote_arg("a\nb").is_err());
    }

    #[test]
    fn remote_command_has_no_shell_operators() {
        let argv = vec![
            "stackspirit".to_owned(),
            "job".to_owned(),
            "retry".to_owned(),
        ];
        let command = remote_command(&argv).unwrap();
        assert_eq!(command, "'stackspirit' 'job' 'retry'");
        assert!(!command.contains(';'));
        assert!(!command.contains("&&"));
        assert!(!command.contains('|'));
    }

    fn make_exe(dir: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join(name);
        std::fs::write(&file, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        file
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ss245-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_local_bin_with_a_minimal_path() {
        let home = scratch("home");
        let exe = make_exe(&home.join(".local/bin"), "stackspirit");
        let search = EngineSearch {
            engine_override: None,
            path_env: Some("/usr/bin:/bin".to_owned()),
            home: Some(home.clone()),
            path_only: false,
        };
        let found = search.resolve().unwrap();
        println!(
            "PATH=/usr/bin:/bin HOME={} -> {}",
            home.display(),
            found.display()
        );
        assert_eq!(found, exe);
        assert!(found.is_absolute());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn override_wins_and_relative_is_refused() {
        let home = scratch("ovr");
        make_exe(&home.join(".local/bin"), "stackspirit");
        let pinned = make_exe(&home.join("pinned"), "my-engine");
        let mut search = EngineSearch {
            engine_override: Some(pinned.display().to_string()),
            path_env: None,
            home: Some(home.clone()),
            path_only: false,
        };
        assert_eq!(search.resolve().unwrap(), pinned);
        search.engine_override = Some("relative/engine".to_owned());
        // A relative value is ignored; resolution falls through to the known dirs.
        assert_eq!(
            search.resolve().unwrap(),
            home.join(".local/bin/stackspirit")
        );
        search.home = None;
        search.path_env = None;
        if let Err(err) = search.resolve() {
            assert!(
                err.override_problem
                    .as_deref()
                    .unwrap()
                    .contains("absolute")
            );
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn missing_engine_lists_directories_tried() {
        let home = scratch("none");
        let search = EngineSearch {
            engine_override: None,
            path_env: Some("/usr/bin:/bin".to_owned()),
            home: Some(home.clone()),
            path_only: false,
        };
        // Only meaningful when the host has no real engine in the system directories.
        if let Err(err) = search.resolve() {
            let text = err.to_string();
            assert!(text.contains(&home.join(".local/bin").display().to_string()));
            assert!(text.contains("/opt/homebrew/bin"));
            assert!(text.contains("/usr/local/bin"));
            assert!(!text.contains("STACKSPIRIT"));
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn home_env_reads_stackspirit_home() {
        let set = |key: &str| (key == "STACKSPIRIT_HOME").then(|| "/home".to_owned());
        assert_eq!(engine_home_from_env(set).as_deref(), Some("/home"));
        let empty = |key: &str| (key == "STACKSPIRIT_HOME").then(String::new);
        assert_eq!(engine_home_from_env(empty), None);
    }
}
