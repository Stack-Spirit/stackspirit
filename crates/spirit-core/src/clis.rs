//! Deterministic developer-CLI scanner for This Mac and the Home VPS.
//!
//! For each well-known CLI the scanner asks two safe questions: does the binary answer a
//! version command, and does its own non-interactive status command say the owner is
//! signed in. Only the exit status and a few fixed markers decide the auth state; no
//! stdout/stderr text from an auth command is ever returned, so a token, key or account
//! identifier in that output can never reach the renderer. Version lines are redacted and
//! capped. Credential files are never opened.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::harnesses::HarnessProbeTarget;
use crate::ssh::command::{CommandOutput, CommandSpec};
use crate::ssh::{CommandRunner, SshRemote};

/// Deadline for one scanner command.
pub const CLI_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Deadline for the whole scan.
pub const CLI_SCAN_TIMEOUT: Duration = Duration::from_secs(25);

/// How a CLI's own status command is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthProbe {
    /// No safe non-interactive check exists (or it would print secrets).
    None,
    /// Exit zero means signed in; any other exit means not signed in.
    ExitCode,
    /// Non-empty stdout means signed in (the command prints only an account label).
    NonEmptyStdout,
}

struct CliSpec {
    id: &'static str,
    binary: &'static str,
    version_args: &'static [&'static str],
    auth_args: &'static [&'static str],
    auth: AuthProbe,
}

const CLI_SPECS: [CliSpec; 28] = [
    CliSpec {
        id: "gh",
        binary: "gh",
        version_args: &["--version"],
        auth_args: &["auth", "status"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "docker",
        binary: "docker",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "supabase",
        binary: "supabase",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    // `stripe config --list` prints API keys, so it is never run.
    CliSpec {
        id: "stripe",
        binary: "stripe",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "vercel",
        binary: "vercel",
        version_args: &["--version"],
        auth_args: &["whoami"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "aws",
        binary: "aws",
        version_args: &["--version"],
        auth_args: &["sts", "get-caller-identity"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "fly",
        binary: "fly",
        version_args: &["version"],
        auth_args: &["auth", "whoami"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "kubectl",
        binary: "kubectl",
        version_args: &["version", "--client"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "gcloud",
        binary: "gcloud",
        version_args: &["--version"],
        auth_args: &[
            "auth",
            "list",
            "--filter=status:ACTIVE",
            "--format=value(account)",
        ],
        auth: AuthProbe::NonEmptyStdout,
    },
    CliSpec {
        id: "railway",
        binary: "railway",
        version_args: &["--version"],
        auth_args: &["whoami"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "az",
        binary: "az",
        version_args: &["--version"],
        auth_args: &["account", "show", "--output", "none"],
        auth: AuthProbe::ExitCode,
    },
    CliSpec {
        id: "terraform",
        binary: "terraform",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "pnpm",
        binary: "pnpm",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "uv",
        binary: "uv",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "cargo",
        binary: "cargo",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "npm",
        binary: "npm",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "git",
        binary: "git",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "node",
        binary: "node",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "bun",
        binary: "bun",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "python3",
        binary: "python3",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "claude",
        binary: "claude",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "codex",
        binary: "codex",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "cursor",
        binary: "cursor",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "agy",
        binary: "agy",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "opencode",
        binary: "opencode",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "gemini",
        binary: "gemini",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "grok",
        binary: "grok",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
    CliSpec {
        id: "stackspirit",
        binary: "stackspirit",
        version_args: &["--version"],
        auth_args: &[],
        auth: AuthProbe::None,
    },
];

/// The ids the scanner checks, in report order.
pub const SCANNED_CLI_IDS: [&str; 28] = [
    "gh",
    "docker",
    "supabase",
    "stripe",
    "vercel",
    "aws",
    "fly",
    "kubectl",
    "gcloud",
    "railway",
    "az",
    "terraform",
    "pnpm",
    "uv",
    "cargo",
    "npm",
    "git",
    "node",
    "bun",
    "python3",
    "claude",
    "codex",
    "cursor",
    "agy",
    "opencode",
    "gemini",
    "grok",
    "stackspirit",
];

/// Safe auth state of one CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliAuthStatus {
    /// The CLI's own status command reported a signed-in account.
    SignedIn,
    /// The CLI's own status command reported no sign-in.
    NotSignedIn,
    /// No safe non-interactive check, or the check could not prove either way.
    Unknown,
    /// The binary is not installed.
    NotInstalled,
}

/// One scanned CLI. No path, token, account name or raw output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliScanEntry {
    /// Stable id (the binary name).
    pub id: String,
    /// True when the binary answered.
    pub installed: bool,
    /// First safe version number, when parsed.
    pub version: Option<String>,
    /// Safe auth state.
    pub auth: CliAuthStatus,
}

/// The scan result for one machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliScanReport {
    /// Where the scan ran.
    pub target: crate::harnesses::HarnessTargetKind,
    /// One entry per scanned CLI, in [`SCANNED_CLI_IDS`] order.
    pub clis: Vec<CliScanEntry>,
    /// True when the overall deadline cut the scan short; missing entries are
    /// reported `not_installed`/`unknown` rather than left out.
    pub timed_out: bool,
}

/// Per-CLI status on both machines. A side is `None` when it was not scanned (for
/// example, no Home VPS is connected).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedCliEntry {
    /// Stable id (the binary name).
    pub id: String,
    /// Status on This Mac.
    pub local: Option<CliScanEntry>,
    /// Status on Home / VPS.
    pub remote: Option<CliScanEntry>,
}

/// One structured report covering `local` (This Mac) and `remote` (Home / VPS).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifiedCliReport {
    /// One entry per catalog CLI, in [`SCANNED_CLI_IDS`] order.
    pub clis: Vec<UnifiedCliEntry>,
    /// True when either scan hit its deadline.
    pub timed_out: bool,
}

impl UnifiedCliReport {
    /// Merges the per-machine reports into one per-CLI view.
    #[must_use]
    pub fn from_reports(local: Option<&CliScanReport>, remote: Option<&CliScanReport>) -> Self {
        let find = |report: Option<&CliScanReport>, id: &str| {
            report.and_then(|r| r.clis.iter().find(|c| c.id == id).cloned())
        };
        Self {
            clis: SCANNED_CLI_IDS
                .iter()
                .map(|id| UnifiedCliEntry {
                    id: (*id).to_owned(),
                    local: find(local, id),
                    remote: find(remote, id),
                })
                .collect(),
            timed_out: local.is_some_and(|r| r.timed_out) || remote.is_some_and(|r| r.timed_out),
        }
    }
}

/// Scans This Mac and (when given) the Home VPS concurrently into one report.
pub async fn scan_clis_unified(
    remote: Option<&HarnessProbeTarget>,
    runner: Arc<dyn CommandRunner>,
) -> UnifiedCliReport {
    let local_target = HarnessProbeTarget::Local;
    let (local, remote_report) = tokio::join!(scan_clis(&local_target, runner.clone()), async {
        match remote {
            Some(target) => Some(scan_clis(target, runner.clone()).await),
            None => None,
        }
    });
    UnifiedCliReport::from_reports(Some(&local), remote_report.as_ref())
}

/// Extracts a safe version number from a CLI's version output: the first
/// whitespace-separated token that starts with a digit (after an optional `v`), cleaned
/// to `[0-9A-Za-z.+-]` and capped at 40 characters.
#[must_use]
pub fn parse_cli_version(text: &str) -> Option<String> {
    for line in text.lines() {
        let redacted = crate::error::redact(line);
        for token in redacted.split(|c: char| c.is_whitespace() || c == '/') {
            let trimmed =
                token.trim_matches(|c: char| matches!(c, ',' | '(' | ')' | '"' | '\'' | ':'));
            let unprefixed = trimmed.strip_prefix('v').unwrap_or(trimmed);
            if unprefixed
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
            {
                let cleaned: String = unprefixed
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
                    .take(40)
                    .collect();
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn classify_auth(probe: AuthProbe, output: &CommandOutput) -> CliAuthStatus {
    match probe {
        AuthProbe::None => CliAuthStatus::Unknown,
        // 127 means the binary vanished; 255 an SSH failure: neither proves anything.
        AuthProbe::ExitCode | AuthProbe::NonEmptyStdout
            if matches!(output.status, 126 | 127 | 255 | -1) =>
        {
            CliAuthStatus::Unknown
        }
        AuthProbe::ExitCode => {
            if output.success() {
                CliAuthStatus::SignedIn
            } else {
                CliAuthStatus::NotSignedIn
            }
        }
        AuthProbe::NonEmptyStdout => {
            if !output.success() {
                CliAuthStatus::NotSignedIn
            } else if output.stdout.iter().any(|byte| !byte.is_ascii_whitespace()) {
                CliAuthStatus::SignedIn
            } else {
                CliAuthStatus::NotSignedIn
            }
        }
    }
}

async fn run_one(
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
    binary: &str,
    args: &[&str],
) -> Option<CommandOutput> {
    let mut argv = vec![binary.to_owned()];
    argv.extend(args.iter().map(|arg| (*arg).to_owned()));
    let wrapped = crate::ssh::with_user_bin_path(&argv);
    let result = match target {
        HarnessProbeTarget::Local => {
            let spec = CommandSpec::new(wrapped[0].clone(), wrapped[1..].to_vec())
                .with_timeout(CLI_COMMAND_TIMEOUT)
                .with_output_cap(64 * 1024);
            tokio::time::timeout(
                CLI_COMMAND_TIMEOUT + Duration::from_secs(1),
                runner.run(&spec),
            )
            .await
        }
        HarnessProbeTarget::HomeVps { target, options } => {
            let remote = SshRemote::new(runner, target.clone(), options.clone());
            tokio::time::timeout(
                CLI_COMMAND_TIMEOUT + Duration::from_secs(1),
                remote.run_with_timeout(&wrapped, CLI_COMMAND_TIMEOUT),
            )
            .await
        }
    };
    result.ok().and_then(Result::ok)
}

async fn scan_one(
    spec: &'static CliSpec,
    target: HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> CliScanEntry {
    let not_installed = CliScanEntry {
        id: spec.id.to_owned(),
        installed: false,
        version: None,
        auth: CliAuthStatus::NotInstalled,
    };
    let Some(output) = run_one(&target, runner.clone(), spec.binary, spec.version_args).await
    else {
        return not_installed;
    };
    if matches!(output.status, 126 | 127 | 255) {
        return not_installed;
    }
    let text = if output.stdout.iter().any(|byte| !byte.is_ascii_whitespace()) {
        output.stdout_text()
    } else {
        output.stderr_text()
    };
    let version = parse_cli_version(&text);
    let auth = if matches!(spec.auth, AuthProbe::None) {
        CliAuthStatus::Unknown
    } else {
        match run_one(&target, runner, spec.binary, spec.auth_args).await {
            Some(auth_output) => classify_auth(spec.auth, &auth_output),
            None => CliAuthStatus::Unknown,
        }
    };
    CliScanEntry {
        id: spec.id.to_owned(),
        installed: true,
        version,
        auth,
    }
}

/// Scans the developer CLIs on `target`. Commands run concurrently, each bounded by
/// [`CLI_COMMAND_TIMEOUT`], and the whole scan by [`CLI_SCAN_TIMEOUT`]; the result always
/// has one entry per CLI.
pub async fn scan_clis(
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
) -> CliScanReport {
    scan_clis_with_deadline(target, runner, CLI_SCAN_TIMEOUT).await
}

pub(crate) async fn scan_clis_with_deadline(
    target: &HarnessProbeTarget,
    runner: Arc<dyn CommandRunner>,
    deadline: Duration,
) -> CliScanReport {
    let mut set = tokio::task::JoinSet::new();
    for (index, spec) in CLI_SPECS.iter().enumerate() {
        let target = target.clone();
        let runner = runner.clone();
        set.spawn(async move { (index, scan_one(spec, target, runner).await) });
    }
    let mut slots: Vec<Option<CliScanEntry>> = vec![None; CLI_SPECS.len()];
    let collected = tokio::time::timeout(deadline, async {
        while let Some(joined) = set.join_next().await {
            if let Ok((index, entry)) = joined {
                slots[index] = Some(entry);
            }
        }
    })
    .await;
    let timed_out = collected.is_err();
    set.abort_all();
    let clis = slots
        .into_iter()
        .enumerate()
        .map(|(index, slot)| {
            slot.unwrap_or_else(|| CliScanEntry {
                id: CLI_SPECS[index].id.to_owned(),
                installed: false,
                version: None,
                auth: CliAuthStatus::NotInstalled,
            })
        })
        .collect();
    CliScanReport {
        target: target.kind(),
        clis,
        timed_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SpiritError;
    use crate::harnesses::HarnessTargetKind;
    use std::collections::HashMap;

    /// Answers by the wrapped binary name and its first argument.
    struct Scripted {
        answers: HashMap<String, CommandOutput>,
        hang: bool,
        calls: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl CommandRunner for Scripted {
        async fn run(&self, spec: &CommandSpec) -> Result<CommandOutput, SpiritError> {
            if self.hang {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            // argv is `sh -c <script> sh <binary> <args...>`.
            let binary = spec.args.get(3).cloned().unwrap_or_default();
            let first = spec.args.get(4).cloned().unwrap_or_default();
            let key = format!("{binary} {first}");
            self.calls.lock().unwrap().push(key.clone());
            Ok(self
                .answers
                .get(&key)
                .cloned()
                .unwrap_or_else(|| CommandOutput::fail(127, "not found")))
        }
    }

    fn scripted(pairs: &[(&str, CommandOutput)]) -> Arc<Scripted> {
        Arc::new(Scripted {
            answers: pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            hang: false,
            calls: std::sync::Mutex::default(),
        })
    }

    fn entry<'a>(report: &'a CliScanReport, id: &str) -> &'a CliScanEntry {
        report.clis.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn versions_are_parsed_and_capped() {
        assert_eq!(
            parse_cli_version("gh version 2.40.1 (2024-01-01)").as_deref(),
            Some("2.40.1")
        );
        assert_eq!(
            parse_cli_version("aws-cli/2.15.0 Python/3.11.6 Darwin").as_deref(),
            Some("2.15.0")
        );
        assert_eq!(
            parse_cli_version("Docker version 24.0.7, build afdd53b").as_deref(),
            Some("24.0.7")
        );
        assert_eq!(parse_cli_version("v1.2.3").as_deref(), Some("1.2.3"));
        assert_eq!(parse_cli_version("no digits here"), None);
        assert!(
            parse_cli_version(&format!("x {}", "9".repeat(200)))
                .unwrap()
                .len()
                <= 40
        );
    }

    #[tokio::test]
    async fn scan_reports_install_version_and_auth_without_leaking_output() {
        let runner = scripted(&[
            (
                "gh --version",
                CommandOutput::ok("gh version 2.40.1 (2024-01-01)\n"),
            ),
            (
                "gh auth",
                CommandOutput::ok(concat!(
                    "Logged in to github.com account octo\n  - Token: gho",
                    "_abcdefghijklmnopqrstuvwxyz0123456789\n"
                )),
            ),
            ("vercel --version", CommandOutput::ok("Vercel CLI 33.0.1\n")),
            (
                "vercel whoami",
                CommandOutput::fail(1, "Error: No existing credentials found"),
            ),
            (
                "aws --version",
                CommandOutput::ok("aws-cli/2.15.0 Python/3.11.6\n"),
            ),
            ("aws sts", CommandOutput::fail(255, "ssh failed")),
            (
                "gcloud --version",
                CommandOutput::ok("Google Cloud SDK 450.0.0\n"),
            ),
            ("gcloud auth", CommandOutput::ok("me@example.com\n")),
            (
                "stripe --version",
                CommandOutput::ok("stripe version 1.19.0\n"),
            ),
            (
                "cargo --version",
                CommandOutput::ok("cargo 1.80.0 (abc 2024)\n"),
            ),
        ]);
        let report = scan_clis(&HarnessProbeTarget::Local, runner).await;
        assert_eq!(report.target, HarnessTargetKind::Local);
        assert_eq!(report.clis.len(), SCANNED_CLI_IDS.len());
        for (entry, id) in report.clis.iter().zip(SCANNED_CLI_IDS) {
            assert_eq!(entry.id, id);
        }
        assert_eq!(entry(&report, "gh").auth, CliAuthStatus::SignedIn);
        assert_eq!(entry(&report, "gh").version.as_deref(), Some("2.40.1"));
        assert_eq!(entry(&report, "vercel").auth, CliAuthStatus::NotSignedIn);
        // 255 is an SSH-level failure, which proves nothing.
        assert_eq!(entry(&report, "aws").auth, CliAuthStatus::Unknown);
        assert_eq!(entry(&report, "gcloud").auth, CliAuthStatus::SignedIn);
        // No safe status command: never guessed, never run.
        assert_eq!(entry(&report, "stripe").auth, CliAuthStatus::Unknown);
        assert!(entry(&report, "stripe").installed);
        assert_eq!(entry(&report, "cargo").auth, CliAuthStatus::Unknown);
        let docker = entry(&report, "docker");
        assert!(!docker.installed);
        assert_eq!(docker.auth, CliAuthStatus::NotInstalled);
        assert!(!report.timed_out);

        let json = serde_json::to_string(&report).unwrap();
        for secret in ["gho_", "octo", "me@example.com", "Token"] {
            assert!(!json.contains(secret), "{secret} leaked");
        }
    }

    #[tokio::test]
    async fn stripe_config_is_never_executed() {
        let runner = scripted(&[(
            "stripe --version",
            CommandOutput::ok("stripe version 1.19.0\n"),
        )]);
        let _ = scan_clis(&HarnessProbeTarget::Local, runner.clone()).await;
        let calls = runner.calls.lock().unwrap();
        assert!(calls.iter().any(|c| c == "stripe --version"));
        assert!(calls.iter().all(|c| !c.starts_with("stripe config")));
    }

    #[tokio::test]
    async fn a_hung_scan_is_bounded_and_complete() {
        let runner = Arc::new(Scripted {
            answers: HashMap::new(),
            hang: true,
            calls: std::sync::Mutex::default(),
        });
        let report = scan_clis_with_deadline(
            &HarnessProbeTarget::Local,
            runner,
            Duration::from_millis(80),
        )
        .await;
        assert!(report.timed_out);
        assert_eq!(report.clis.len(), SCANNED_CLI_IDS.len());
        assert!(report.clis.iter().all(|c| !c.installed));
    }
}
