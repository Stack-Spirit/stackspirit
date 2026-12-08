//! `stackspirit home migrate` — the offline move of a state directory.
//!
//! `--move` copies to a sibling staging directory, verifies the copy
//! with a read-only open, swaps it into place and leaves the old directory beside it under a
//! `.premove` name. It never edits a database and never deletes the original.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde::Serialize;
use stackspirit_store::{NodePaths, StateKind};

use crate::cli::Global;
use crate::output::print_json;
use crate::{CliError, IoStreams};

/// Arguments for `stackspirit home`.
#[derive(Debug, Clone, Args)]
pub struct HomeArgs {
    /// The home subcommand.
    #[command(subcommand)]
    pub command: HomeCommand,
}

/// `stackspirit home` subcommands.
#[derive(Debug, Clone, Subcommand)]
pub enum HomeCommand {
    /// Move a stopped home to a new directory.
    Migrate(HomeMigrateArgs),
}

/// Arguments for `stackspirit home migrate`.
#[derive(Debug, Clone, Args)]
pub struct HomeMigrateArgs {
    /// Copy a stopped home to `--to` and leave the old path as a symlink.
    #[arg(long = "move", required = true, requires = "to")]
    pub move_: bool,
    /// Destination directory for `--move` (must not exist).
    #[arg(long, value_name = "DIR")]
    pub to: Option<PathBuf>,
    /// Which state directory `--move` moves: `home` (default), `agent` or `control`.
    #[arg(long, value_name = "KIND", default_value = "home")]
    pub kind: String,
    /// Print the plan and write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Confirm the changes.
    #[arg(long)]
    pub yes: bool,
    /// With `--move`: do not leave a symlink at the old path.
    #[arg(long)]
    pub no_link: bool,
}

/// Machine-readable result of `home migrate`.
#[derive(Debug, Clone, Serialize)]
pub struct HomeMigrateReport {
    /// Always `move`.
    pub mode: String,
    /// True when nothing was written.
    pub dry_run: bool,
    /// Source of a move.
    pub from: Option<String>,
    /// Destination of a move.
    pub to: Option<String>,
    /// Where the original was left after a move.
    pub backup: Option<String>,
    /// Old tmux socket name (move mode).
    pub old_tmux_socket: Option<String>,
    /// New tmux socket name (move mode).
    pub new_tmux_socket: Option<String>,
}

/// Runs `stackspirit home` with a built context.
pub fn run(global: &Global, io: &mut dyn IoStreams, args: &HomeArgs) -> Result<i32, CliError> {
    let HomeCommand::Migrate(args) = &args.command;
    migrate(global.json, io, args, None, global.home.as_deref())
}

/// Runs `home migrate` against an explicit `$HOME` (tests) or the process environment.
pub fn migrate(
    json: bool,
    io: &mut dyn IoStreams,
    args: &HomeMigrateArgs,
    home_override: Option<&Path>,
    home_flag: Option<&Path>,
) -> Result<i32, CliError> {
    let home = match home_override {
        Some(home) => home.to_path_buf(),
        None => std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| CliError::NotFound("HOME is not set".to_owned()))?,
    };
    let mut report = HomeMigrateReport {
        mode: "move".to_owned(),
        dry_run: args.dry_run,
        from: None,
        to: None,
        backup: None,
        old_tmux_socket: None,
        new_tmux_socket: None,
    };
    move_state(&home, home_flag, args, &mut report)?;
    if json {
        print_json(io, &report)?;
    } else {
        print_human(io, &report)?;
    }
    Ok(0)
}

/// Returns true when a path exists, including a dangling symlink.
fn exists_any(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Parses `--kind`.
fn parse_kind(text: &str) -> Result<StateKind, CliError> {
    match text {
        "home" => Ok(StateKind::Home),
        "agent" => Ok(StateKind::Agent),
        "control" => Ok(StateKind::Control),
        other => Err(CliError::Invalid(format!(
            "unknown --kind {other}; expected home, agent or control"
        ))),
    }
}

/// Plans and (with `--yes`) performs the offline move.
fn move_state(
    home: &Path,
    home_flag: Option<&Path>,
    args: &HomeMigrateArgs,
    report: &mut HomeMigrateReport,
) -> Result<(), CliError> {
    if !args.dry_run && !args.yes {
        return Err(CliError::Guard(
            "home migrate --move changes the filesystem; run with --dry-run to see the plan, or --yes to apply"
                .to_owned(),
        ));
    }
    let kind = parse_kind(&args.kind)?;
    let to = args
        .to
        .clone()
        .ok_or_else(|| CliError::Invalid("--move needs --to DIR".to_owned()))?;
    let flag = if kind == StateKind::Home { home_flag } else { None };
    let resolved = crate::ctx::resolve_state(kind, flag)?;
    // An explicit path is used as given; a fresh machine has nothing to move.
    let source_spelling = resolved.path.clone();
    // An agent or control directory can exist before its marker does.
    let partial = kind != StateKind::Home && source_spelling.is_dir();
    if !source_spelling.join(kind.marker()).is_file() && !partial {
        return Err(CliError::NotFound(format!(
            "{} has no {}; nothing to move",
            source_spelling.display(),
            kind.marker()
        )));
    }
    let real_source = std::fs::canonicalize(&source_spelling)?;
    if exists_any(&to) {
        return Err(CliError::Conflict(format!("{} already exists", to.display())));
    }
    let parent = to
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| CliError::Invalid(format!("{} has no parent directory", to.display())))?;
    let parent = std::fs::canonicalize(parent)
        .map_err(|error| CliError::NotFound(format!("parent of {}: {error}", to.display())))?;
    let name = to
        .file_name()
        .ok_or_else(|| CliError::Invalid(format!("{} has no file name", to.display())))?;
    let real_dest = parent.join(name);
    if real_dest.starts_with(&real_source) || real_source.starts_with(&real_dest) {
        return Err(CliError::Invalid(
            "source and destination must not contain each other".to_owned(),
        ));
    }

    refuse_if_live(kind, home, &real_source)?;

    report.from = Some(real_source.display().to_string());
    report.to = Some(real_dest.display().to_string());
    let backup = backup_path(&real_source);
    report.backup = Some(backup.display().to_string());
    if kind == StateKind::Home {
        report.old_tmux_socket = Some(stackspirit_tmux::socket_name_for_home(&real_source));
        // The destination does not exist yet; its socket name hashes the canonical path it will have.
        report.new_tmux_socket = Some(stackspirit_tmux::socket_name_for_home(&real_dest));
    }
    if args.dry_run {
        return Ok(());
    }

    // Every spelling under $HOME that currently resolves to the source must keep working.
    let mut candidates: Vec<PathBuf> = vec![home.join(kind.dir_name())];
    if let Some(flag) = flag {
        candidates.push(flag.to_path_buf());
    }
    candidates.dedup();
    let spellings: Vec<PathBuf> = candidates
        .into_iter()
        .filter(|path| std::fs::canonicalize(path).is_ok_and(|real| real == real_source))
        .collect();

    let staging = parent.join(format!(".{}.staging-{}", name.to_string_lossy(), std::process::id()));
    if exists_any(&staging) {
        return Err(CliError::Conflict(format!("{} already exists", staging.display())));
    }
    if let Err(error) = copy_tree(&real_source, &staging).and_then(|()| verify_copy(kind, &staging)) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    // Re-check immediately before the swap: a supervisor may have started during the copy.
    if let Err(error) = refuse_if_live(kind, home, &real_source) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }
    std::fs::rename(&staging, &real_dest)?;
    if let Err(error) = std::fs::rename(&real_source, &backup) {
        // Roll back: the original is still in place, so remove only our copy.
        let _ = std::fs::remove_dir_all(&real_dest);
        return Err(CliError::Io(error));
    }
    for spelling in spellings {
        let is_link = std::fs::symlink_metadata(&spelling).is_ok_and(|meta| meta.file_type().is_symlink());
        if is_link {
            std::fs::remove_file(&spelling)?;
        } else if args.no_link {
            continue;
        }
        symlink(&real_dest, &spelling)?;
    }
    Ok(())
}

/// Returns `<dir>.premove`, with a numeric suffix when that name is taken.
fn backup_path(dir: &Path) -> PathBuf {
    let base = format!("{}.premove", dir.display());
    let mut candidate = PathBuf::from(&base);
    let mut index = 1;
    while exists_any(&candidate) {
        candidate = PathBuf::from(format!("{base}-{index}"));
        index += 1;
    }
    candidate
}

/// Refuses while anything is using the state directory.
fn refuse_if_live(kind: StateKind, home: &Path, root: &Path) -> Result<(), CliError> {
    match kind {
        StateKind::Home => {
            if let Some(pid) = lock_pid(&NodePaths::new(root).supervisor_lock_path()) {
                return Err(CliError::Conflict(format!(
                    "supervisor.lock names live process {pid}; run `stackspirit down` first"
                )));
            }
            // The agent on this machine shares the account; moving the home under it is refused too.
            let mut agent_dirs: Vec<PathBuf> = vec![home.join(StateKind::Agent.dir_name())];
            if let Ok(resolved) = crate::ctx::resolve_state(StateKind::Agent, None) {
                agent_dirs.push(resolved.path);
            }
            for dir in agent_dirs {
                refuse_if_agent_live(&dir)?;
            }
            let orchestrators = root.join("orchestrators");
            if let Ok(entries) = std::fs::read_dir(&orchestrators) {
                for entry in entries.flatten() {
                    let pid_file = entry
                        .path()
                        .join(stackspirit_core::surface::orchestrator::KEEPER_PID_FILE);
                    if let Some(pid) = lock_pid(&pid_file) {
                        return Err(CliError::Conflict(format!(
                            "orchestrator host {} is running (pid {pid}); stop it first",
                            entry.file_name().to_string_lossy()
                        )));
                    }
                }
            }
        }
        StateKind::Agent => refuse_if_agent_live(root)?,
        StateKind::Control => {}
    }
    Ok(())
}

/// Refuses when the agent socket under `dir` accepts a connection.
fn refuse_if_agent_live(dir: &Path) -> Result<(), CliError> {
    let socket = dir.join(stackspirit_agent::socket::AGENT_SOCKET_FILE);
    if socket.exists() && std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        return Err(CliError::Conflict(format!(
            "agent socket {} is live; stop `stackspirit agent run` first",
            socket.display()
        )));
    }
    Ok(())
}

/// Reads a pid file and returns the pid when that process is alive.
fn lock_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    let pid: u32 = text.lines().next()?.trim().parse().ok()?;
    crate::ctx::pid_alive(pid).then_some(pid)
}

/// Copies a directory tree, keeping symlinks, permissions and modification times.
fn copy_tree(from: &Path, to: &Path) -> Result<(), CliError> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            symlink(std::fs::read_link(&source)?, &target)?;
        } else if file_type.is_dir() {
            copy_tree(&source, &target)?;
        } else if file_type.is_file() {
            std::fs::copy(&source, &target)?;
            if let Ok(modified) = std::fs::metadata(&source).and_then(|meta| meta.modified()) {
                if let Ok(file) = std::fs::File::options().write(true).open(&target) {
                    let _ = file.set_modified(modified);
                }
            }
        }
        // Sockets and fifos are runtime artefacts of a stopped node; they are not copied.
    }
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?;
    Ok(())
}

/// Opens the copy read-only and runs the database checks `doctor` runs.
fn verify_copy(kind: StateKind, copy: &Path) -> Result<(), CliError> {
    if kind == StateKind::Home && !copy.join(kind.marker()).is_file() {
        return Err(CliError::Invalid(format!("copy is missing {}", kind.marker())));
    }
    match kind {
        StateKind::Home => crate::cmd::doctor::verify_home_read_only(&NodePaths::new(copy))
            .map_err(|detail| CliError::Invalid(format!("copy failed verification: {detail}"))),
        StateKind::Agent | StateKind::Control => {
            // A partial agent or control directory has no marker yet; there is nothing to parse.
            if !copy.join(kind.marker()).is_file() {
                return Ok(());
            }
            let text = std::fs::read_to_string(copy.join(kind.marker()))?;
            serde_json::from_str::<serde_json::Value>(&text)
                .map(|_| ())
                .map_err(|error| CliError::Invalid(format!("copy failed verification: {}: {error}", kind.marker())))
        }
    }
}

/// Prints the human report.
fn print_human(io: &mut dyn IoStreams, report: &HomeMigrateReport) -> Result<(), CliError> {
    let verb = if report.dry_run { "would" } else { "did" };
    let (Some(from), Some(to), Some(backup)) = (&report.from, &report.to, &report.backup) else {
        return Ok(());
    };
    writeln!(io.out(), "{verb} copy {from} -> {to}")?;
    writeln!(
        io.out(),
        "{verb} keep the original at {backup}; delete it when you are satisfied"
    )?;
    if let (Some(old), Some(new)) = (&report.old_tmux_socket, &report.new_tmux_socket) {
        writeln!(io.out(), "tmux socket: old {old}, new {new}")?;
        writeln!(io.out(), "to keep the old tmux view: STACKSPIRIT_TMUX_SOCKET={old}")?;
    }
    if report.dry_run {
        writeln!(io.out(), "dry run: nothing was written")?;
    }
    Ok(())
}
