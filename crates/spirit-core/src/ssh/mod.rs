//! Outbound SSH transport: target validation, argv construction and a runner wrapper.

pub mod command;
pub mod fingerprint;
pub mod keygen;
pub mod known_hosts;
pub mod password_install;
pub(crate) mod remote_file;
pub mod runner;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::SpiritError;
use crate::ssh::command::{
    CommandOutput, CommandSpec, OUTPUT_CAP_BYTES, READ_TIMEOUT, remote_command,
};
pub use command::{WRITE_TIMEOUT, quote_arg};
pub use fingerprint::{HostKeyScan, ScannedHostKey, scan_host_keys};
pub use keygen::{
    AppKey, AppKeyOptions, SSH_KEYCHAIN_PREFIX, UnlockedAppKey, create_app_key, unlock_app_key,
};
pub use password_install::{
    AuthorizedKeysMerge, PasswordAuthOutcome, PasswordAuthUnsupported, PasswordInstallOutcome,
    PasswordInstallRequest, install_public_key_with_password, merge_authorized_keys,
};
pub use runner::{CommandRunner, FakeCommandRunner, SystemCommandRunner};

/// The SSH destination for one host profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SshTarget {
    /// SSH user.
    pub user: String,
    /// DNS name or IP address. No scheme, `@`, or whitespace.
    pub host: String,
    /// SSH port.
    pub port: u16,
}

impl SshTarget {
    /// Validates and builds a target.
    pub fn new(
        user: impl Into<String>,
        host: impl Into<String>,
        port: u16,
    ) -> Result<Self, SpiritError> {
        let target = Self {
            user: user.into(),
            host: host.into(),
            port,
        };
        target.validate()?;
        Ok(target)
    }

    /// Validates the user, host and port without touching the network.
    pub fn validate(&self) -> Result<(), SpiritError> {
        if self.user.is_empty()
            || self.user.starts_with('-')
            || !self
                .user
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(SpiritError::invalid_input(
                "ssh.user",
                "use letters, digits, '.', '_' and '-' only",
            ));
        }
        if self.host.is_empty()
            || self.host.starts_with('-')
            || self.host.len() > 253
            || !self.host.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%')
            })
        {
            return Err(SpiritError::invalid_input(
                "ssh.host",
                "use a DNS name or IP address without a scheme, '@', or whitespace",
            ));
        }
        if self.port == 0 {
            return Err(SpiritError::invalid_input("ssh.port", "must be 1-65535"));
        }
        Ok(())
    }

    /// Returns `user@host`.
    #[must_use]
    pub fn destination(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    /// Returns the `known_hosts` host pattern, including the non-default port.
    #[must_use]
    pub fn known_hosts_pattern(&self) -> String {
        if self.port == 22 {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        }
    }
}

/// Options that shape the local `ssh` argv. They never contain key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshOptions {
    /// App-private `known_hosts` path.
    pub known_hosts: PathBuf,
    /// Identity file path, when the user selected one. The file is never read.
    pub identity_file: Option<PathBuf>,
    /// SSH connect timeout.
    pub connect_timeout_secs: u64,
    /// Keepalive interval.
    pub server_alive_interval_secs: u64,
    /// Keepalive count.
    pub server_alive_count_max: u32,
}

impl SshOptions {
    /// Builds options with the documented defaults.
    #[must_use]
    pub fn new(known_hosts: impl Into<PathBuf>) -> Self {
        Self {
            known_hosts: known_hosts.into(),
            identity_file: None,
            connect_timeout_secs: 8,
            server_alive_interval_secs: 15,
            server_alive_count_max: 3,
        }
    }

    /// Sets an identity file path (path only; never read).
    #[must_use]
    pub fn with_identity_file(mut self, identity_file: Option<PathBuf>) -> Self {
        self.identity_file = identity_file;
        self
    }
}

/// Builds the local `ssh` command for one remote argv.
pub fn ssh_command(
    target: &SshTarget,
    options: &SshOptions,
    remote_argv: &[String],
    timeout: Duration,
) -> Result<CommandSpec, SpiritError> {
    ssh_command_with_output_cap(target, options, remote_argv, timeout, OUTPUT_CAP_BYTES)
}

/// Builds the local `ssh` command with an explicit stdout cap.
///
/// The cap is used only for the bounded ASIF package transfer; every JSON read keeps
/// the 16 MiB document cap.
pub fn ssh_command_with_output_cap(
    target: &SshTarget,
    options: &SshOptions,
    remote_argv: &[String],
    timeout: Duration,
    output_cap: usize,
) -> Result<CommandSpec, SpiritError> {
    ssh_command_inner(target, options, remote_argv, timeout, output_cap, false)
}

/// Builds the local `ssh` command for the one hidden-prompt write.
///
/// `-tt` forces a remote pty even though StackSpirit's stdin is a pipe, which is what
/// `stackspirit secret set` checks before it hides echo. Every other command keeps
/// [`ssh_command`]: a pty would merge streams and translate line endings for no reason.
/// `BatchMode`, strict host-key checking, the app-private `known_hosts`, the normal
/// timeouts and keepalives, and `IdentitiesOnly` when an identity file is selected are
/// all preserved.
pub fn ssh_command_with_pty(
    target: &SshTarget,
    options: &SshOptions,
    remote_argv: &[String],
    timeout: Duration,
) -> Result<CommandSpec, SpiritError> {
    ssh_command_inner(
        target,
        options,
        remote_argv,
        timeout,
        OUTPUT_CAP_BYTES,
        true,
    )
}

fn ssh_command_inner(
    target: &SshTarget,
    options: &SshOptions,
    remote_argv: &[String],
    timeout: Duration,
    output_cap: usize,
    force_pty: bool,
) -> Result<CommandSpec, SpiritError> {
    target.validate()?;
    let mut args = vec![
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
        "-o".to_owned(),
        format!("UserKnownHostsFile={}", options.known_hosts.display()),
        "-o".to_owned(),
        format!("ConnectTimeout={}", options.connect_timeout_secs),
        "-o".to_owned(),
        format!("ServerAliveInterval={}", options.server_alive_interval_secs),
        "-o".to_owned(),
        format!("ServerAliveCountMax={}", options.server_alive_count_max),
    ];
    if let Some(identity_file) = &options.identity_file {
        args.push("-i".to_owned());
        args.push(identity_file.display().to_string());
        args.push("-o".to_owned());
        args.push("IdentitiesOnly=yes".to_owned());
    }
    if force_pty {
        args.push("-tt".to_owned());
    }
    args.push("-p".to_owned());
    args.push(target.port.to_string());
    args.push("--".to_owned());
    args.push(target.destination());
    args.push(remote_command(remote_argv)?);
    Ok(CommandSpec::new("ssh", args)
        .with_timeout(timeout)
        .with_output_cap(output_cap))
}

/// A target plus the runner and options needed to execute remote argv arrays.
#[derive(Clone)]
pub struct SshRemote {
    /// Injected process runner.
    pub runner: Arc<dyn CommandRunner>,
    /// Destination.
    pub target: SshTarget,
    /// SSH options.
    pub options: SshOptions,
}

impl std::fmt::Debug for SshRemote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshRemote")
            .field("target", &self.target)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl SshRemote {
    /// Builds a remote handle from an injected runner.
    #[must_use]
    pub fn new(runner: Arc<dyn CommandRunner>, target: SshTarget, options: SshOptions) -> Self {
        Self {
            runner,
            target,
            options,
        }
    }

    /// Runs a fixed remote argv array with the read timeout.
    pub async fn run(&self, argv: &[String]) -> Result<CommandOutput, SpiritError> {
        self.run_with_timeout(argv, READ_TIMEOUT).await
    }

    /// Rewrites an engine program in `argv[0]` to the engine binary for this destination.
    /// Returns `None` when `argv[0]` is not the engine.
    fn engine_argv(&self, argv: &[String]) -> Option<Vec<String>> {
        let first = argv.first()?;
        if first != command::ENGINE_BINARY {
            return None;
        }
        let mut resolved = argv.to_vec();
        resolved[0] = command::engine_binary_for(&self.target.destination()).to_owned();
        Some(resolved)
    }

    /// Runs `argv` with the engine program resolved for this destination. When an engine
    /// invocation exits 127 (not found on the remote host's default non-login SSH `PATH`),
    /// retries once with `$HOME/.local/bin`, `$HOME/.cargo/bin`, and `/opt/homebrew/bin`
    /// prepended so user-local installs work without requiring `sudo` symlinks.
    async fn run_engine_aware<F, Fut>(
        &self,
        argv: &[String],
        mut run: F,
    ) -> Result<CommandOutput, SpiritError>
    where
        F: FnMut(Vec<String>) -> Fut,
        Fut: std::future::Future<Output = Result<CommandOutput, SpiritError>>,
    {
        let resolved = self.engine_argv(argv);
        let is_engine = resolved.is_some();
        let initial = resolved.unwrap_or_else(|| argv.to_vec());
        let output = run(initial.clone()).await?;
        if is_engine && output.status == 127 {
            return run(with_user_bin_path(&initial)).await;
        }
        Ok(output)
    }

    /// Runs a fixed remote argv array with an explicit timeout.
    pub async fn run_with_timeout(
        &self,
        argv: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, SpiritError> {
        self.run_engine_aware(argv, |argv| async move {
            let spec = ssh_command(&self.target, &self.options, &argv, timeout)?;
            self.runner.run(&spec).await
        })
        .await
    }

    /// Runs a fixed remote argv array with an explicit timeout and stdout cap.
    pub async fn run_with_cap(
        &self,
        argv: &[String],
        timeout: Duration,
        output_cap: usize,
    ) -> Result<CommandOutput, SpiritError> {
        self.run_engine_aware(argv, |argv| async move {
            let spec = ssh_command_with_output_cap(
                &self.target,
                &self.options,
                &argv,
                timeout,
                output_cap,
            )?;
            self.runner.run(&spec).await
        })
        .await
    }

    /// Runs a fixed remote argv array while streaming `stdin` bytes to it.
    ///
    /// The stdin length is bounded by the caller before this method is called. The
    /// process never goes through a local shell, and stdout keeps the JSON document cap.
    pub async fn run_with_stdin(
        &self,
        argv: &[String],
        stdin: Vec<u8>,
        timeout: Duration,
        output_cap: usize,
    ) -> Result<CommandOutput, SpiritError> {
        self.run_engine_aware(argv, |argv| {
            let stdin = stdin.clone();
            async move {
                let spec = ssh_command_with_output_cap(
                    &self.target,
                    &self.options,
                    &argv,
                    timeout,
                    output_cap,
                )?
                .with_stdin(stdin);
                self.runner.run(&spec).await
            }
        })
        .await
    }

    /// Runs a remote argv array that opens a hidden prompt, then writes `input`.
    ///
    /// This is the only pty path. The caller validates `input` and owns it in zeroizing
    /// storage; the runner writes it only after `prompt` appears on the remote output.
    /// No other command uses `-tt` or this method.
    pub async fn run_with_prompt(
        &self,
        argv: &[String],
        prompt: &str,
        input: &[u8],
        timeout: Duration,
    ) -> Result<CommandOutput, SpiritError> {
        let resolved = self.engine_argv(argv);
        let is_engine = resolved.is_some();
        let initial = resolved.unwrap_or_else(|| argv.to_vec());
        let spec = ssh_command_with_pty(&self.target, &self.options, &initial, timeout)?;
        let output = self.runner.run_with_prompt(&spec, prompt, input).await?;
        if is_engine && output.status == 127 {
            let fallback = with_user_bin_path(&initial);
            let spec = ssh_command_with_pty(&self.target, &self.options, &fallback, timeout)?;
            return self.runner.run_with_prompt(&spec, prompt, input).await;
        }
        Ok(output)
    }

    /// Returns the known_hosts path.
    #[must_use]
    pub fn known_hosts_path(&self) -> &Path {
        &self.options.known_hosts
    }
}

/// Wraps a remote argv so user-local install directories (`~/.local/bin`, `~/.cargo/bin`,
/// `/opt/homebrew/bin`) are on `PATH` during non-login SSH invocations. Every argument
/// stays single-quoted by [`remote_command`] and is passed via positional `"$@"`.
pub(crate) fn with_user_bin_path(argv: &[String]) -> Vec<String> {
    let mut wrapped = Vec::with_capacity(argv.len() + 4);
    wrapped.push("sh".to_owned());
    wrapped.push("-c".to_owned());
    wrapped.push(
        "PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH\" exec \"$@\"".to_owned(),
    );
    wrapped.push("sh".to_owned());
    wrapped.extend_from_slice(argv);
    wrapped
}
