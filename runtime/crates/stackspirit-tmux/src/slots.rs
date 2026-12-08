//! Managed fixed-slot windows on the private StackSpirit tmux server.
//!
//! One shared session (`stackspirit`) holds numbered windows `1..N`, one per automated worker
//! slot. A slot window is recycled in place when the next job claims it: the pane is respawned,
//! its scrollback is cleared and the window is renamed. When a job finishes its final screen stays
//! visible (`remain-on-exit on`) until the next claim. Windows above `N` are overflow windows for
//! a human "resume in terminal" when every slot is busy; they carry `@overflow=1`, run with
//! `remain-on-exit off` and disappear when their process exits.
//!
//! Every window is tagged `@stackspirit=1`. Nothing here ever types into a pane.

use std::path::Path;

use crate::error::TmuxError;
use crate::quote::window_command;
use crate::tmux::Tmux;

/// Name of the shared private tmux session.
pub const MANAGED_SESSION: &str = "stackspirit";
/// Window option that marks a window as managed by StackSpirit.
pub const MANAGED_TAG: &str = "@stackspirit";
/// Window option set on overflow (human) windows.
pub const OVERFLOW_TAG: &str = "@overflow";
/// Scrollback lines kept per pane.
pub const HISTORY_LIMIT: u32 = 20_000;
/// Highest number of fixed slots one host may configure.
pub const MAX_SLOTS: u32 = 256;

const SLOT_FORMAT: &str = "#{window_id}|#{window_index}|#{@stackspirit}|#{@overflow}|#{pane_dead}";

/// A managed window's immutable id and numeric index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotWindow {
    /// Immutable tmux window id such as `@4`.
    pub window_id: String,
    /// Numeric window index (`1..N` for slots, above `N` for overflow).
    pub window_index: u32,
}

/// State of one managed window as read back from tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWindowState {
    /// Immutable tmux window id.
    pub window_id: String,
    /// Numeric window index.
    pub window_index: u32,
    /// Whether the window carries `@stackspirit=1`.
    pub tagged: bool,
    /// Whether it is an overflow window.
    pub overflow: bool,
    /// Whether its pane process has exited (the final screen is still shown).
    pub pane_dead: bool,
}

struct Listed {
    state: ManagedWindowState,
}

fn parse_listing(line: &str) -> Option<Listed> {
    let fields: Vec<&str> = line.split('|').collect();
    if fields.len() != 5 {
        return None;
    }
    Some(Listed {
        state: ManagedWindowState {
            window_id: fields[0].to_owned(),
            window_index: fields[1].parse().ok()?,
            tagged: fields[2] == "1",
            overflow: fields[3] == "1",
            pane_dead: fields[4] == "1",
        },
    })
}

fn require_window_id(id: &str) -> Result<(), TmuxError> {
    let valid = id.len() > 1 && id.starts_with('@') && id[1..].bytes().all(|b| b.is_ascii_digit());
    if valid {
        Ok(())
    } else {
        Err(TmuxError::InvalidName {
            kind: "window id",
            value: id.to_owned(),
        })
    }
}

fn require_title(title: &str) -> Result<(), TmuxError> {
    if title.is_empty() || title.chars().count() > 100 || title.chars().any(char::is_control) || title.starts_with('-')
    {
        return Err(TmuxError::InvalidName {
            kind: "title",
            value: title.to_owned(),
        });
    }
    Ok(())
}

fn require_slot(slot: u32) -> Result<(), TmuxError> {
    if (1..=MAX_SLOTS).contains(&slot) {
        Ok(())
    } else {
        Err(TmuxError::Refused("slot index is outside 1..=256"))
    }
}

fn idle_argv() -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), "exec cat".to_owned()]
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// Argv for the tagged fixed-window respawn used by `up --replace`. Lives here because this is
/// the only module the safety grep allows to name the pane-respawn command.
pub(crate) fn respawn_args(target: &str, cwd: Option<&Path>, command: String) -> Vec<String> {
    let mut args = vec![
        "respawn-pane".to_owned(),
        "-k".to_owned(),
        "-t".to_owned(),
        target.to_owned(),
    ];
    if let Some(cwd) = cwd {
        args.push("-c".to_owned());
        args.push(cwd.display().to_string());
    }
    args.push("--".to_owned());
    args.push(command);
    args
}

impl Tmux {
    fn list_managed(&self) -> Result<Vec<Listed>, TmuxError> {
        let list = vec![
            "list-windows".to_owned(),
            "-t".to_owned(),
            format!("={MANAGED_SESSION}"),
            "-F".to_owned(),
            SLOT_FORMAT.to_owned(),
        ];
        let output = self.execute(&list)?;
        if !output.status.success() {
            if self.session_exists_raw(MANAGED_SESSION)? {
                return Err(Self::command_error(&list, &output));
            }
            return Ok(Vec::new());
        }
        Ok(output.stdout.lines().filter_map(parse_listing).collect())
    }

    fn set_window_flag(&self, id: &str, option: &str, value: &str) -> Result<(), TmuxError> {
        self.set_option(id, option, value)
    }

    fn tag_managed(&self, id: &str) -> Result<(), TmuxError> {
        self.set_window_flag(id, MANAGED_TAG, "1")
    }

    /// Create the `stackspirit` session and windows `1..=count`, idempotently.
    ///
    /// The session is configured with `base-index 1`, `history-limit 20000`, `mouse on` and
    /// `set-titles on`. Each slot window gets `remain-on-exit on`. A pre-existing window at a slot
    /// index that is not tagged `@stackspirit=1` is refused, never adopted.
    pub fn ensure_slots(&self, count: u32) -> Result<Vec<SlotWindow>, TmuxError> {
        require_slot(count)?;
        if !self.session_exists_raw(MANAGED_SESSION)? {
            // A throwaway holder keeps the session alive while options are applied, so every
            // real slot pane is created with the final history limit.
            let command = window_command(&idle_argv(), &[])?;
            let create = vec![
                "new-session".to_owned(),
                "-d".to_owned(),
                "-s".to_owned(),
                MANAGED_SESSION.to_owned(),
                "-n".to_owned(),
                "holder".to_owned(),
                "--".to_owned(),
                command,
            ];
            self.run_checked(&create)?;
            for (option, value) in [
                ("base-index", "1"),
                ("history-limit", "20000"),
                ("mouse", "on"),
                ("set-titles", "on"),
            ] {
                self.run_checked(&args(&["set-option", "-t", MANAGED_SESSION, option, value]))?;
            }
            self.record_server()?;
        }
        let existing = self.list_managed()?;
        let mut out = Vec::new();
        for slot in 1..=count {
            if let Some(found) = existing.iter().find(|w| w.state.window_index == slot) {
                if !found.state.tagged {
                    return Err(TmuxError::NotTagged {
                        session: MANAGED_SESSION.to_owned(),
                        name: slot.to_string(),
                    });
                }
                out.push(SlotWindow {
                    window_id: found.state.window_id.clone(),
                    window_index: slot,
                });
                continue;
            }
            let command = window_command(&idle_argv(), &[])?;
            let target = format!("{MANAGED_SESSION}:{slot}");
            let create = vec![
                "new-window".to_owned(),
                "-d".to_owned(),
                "-P".to_owned(),
                "-F".to_owned(),
                "#{window_id}".to_owned(),
                "-t".to_owned(),
                target,
                "-n".to_owned(),
                format!("{slot}:idle"),
                "--".to_owned(),
                command,
            ];
            let id = self.run_checked(&create)?.trim().to_owned();
            self.tag_managed(&id)?;
            self.set_window_flag(&id, "remain-on-exit", "on")?;
            out.push(SlotWindow {
                window_id: id,
                window_index: slot,
            });
        }
        // Drop the holder (index 0 or whatever tmux gave it) now that real windows exist.
        let holder = format!("{MANAGED_SESSION}:holder");
        let listing = self.execute(&args(&[
            "list-windows",
            "-t",
            &format!("={MANAGED_SESSION}"),
            "-F",
            "#{window_name}",
        ]))?;
        if listing.status.success() && listing.stdout.lines().any(|name| name == "holder") {
            let _ = self.execute(&args(&["kill-window", "-t", &holder]));
        }
        Ok(out)
    }

    /// Run `argv` in slot `slot_index`, recycling its window in place.
    ///
    /// Order: `clear-history`, `respawn-pane -k`, `rename-window`. The window id and index are
    /// unchanged. The slot must already exist ([`Tmux::ensure_slots`]) and be tagged.
    pub fn assign_slot(
        &self,
        slot_index: u32,
        title: &str,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<SlotWindow, TmuxError> {
        require_slot(slot_index)?;
        require_title(title)?;
        Self::check_cwd(cwd)?;
        let command = window_command(argv, &[])?;
        let slot = self.slot_window(slot_index)?;
        let id = slot.window_id.clone();
        self.run_checked(&args(&["clear-history", "-t", &id]))?;
        let mut respawn = args(&["respawn-pane", "-k", "-t", &id]);
        if let Some(cwd) = cwd {
            respawn.push("-c".to_owned());
            respawn.push(cwd.display().to_string());
        }
        respawn.push("--".to_owned());
        respawn.push(command);
        self.run_checked(&respawn)?;
        self.run_checked(&args(&["rename-window", "-t", &id, title]))?;
        Ok(slot)
    }

    /// Rename a finished slot to its `(done)` title; the final screen stays visible.
    pub fn mark_slot_done(&self, slot_index: u32, title: &str) -> Result<(), TmuxError> {
        require_slot(slot_index)?;
        require_title(title)?;
        let slot = self.slot_window(slot_index)?;
        self.run_checked(&args(&["rename-window", "-t", &slot.window_id, title]))
            .map(|_| ())
    }

    /// Open an overflow window above the fixed slots for a manual human takeover.
    ///
    /// `slot_count` is the number of fixed slots `N`; the new window gets the next free index
    /// above `N`. It is tagged `@stackspirit=1` and `@overflow=1` and runs with
    /// `remain-on-exit off`, so it closes when the process exits.
    pub fn open_overflow_window(
        &self,
        slot_count: u32,
        title: &str,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<SlotWindow, TmuxError> {
        require_slot(slot_count)?;
        require_title(title)?;
        Self::check_cwd(cwd)?;
        let command = window_command(argv, &[])?;
        if !self.session_exists_raw(MANAGED_SESSION)? {
            self.ensure_slots(slot_count)?;
        }
        let top = self
            .list_managed()?
            .iter()
            .map(|w| w.state.window_index)
            .max()
            .unwrap_or(0)
            .max(slot_count);
        let mut create = vec![
            "new-window".to_owned(),
            "-d".to_owned(),
            "-P".to_owned(),
            "-F".to_owned(),
            "#{window_id}|#{window_index}".to_owned(),
            "-t".to_owned(),
            format!("{MANAGED_SESSION}:{}", top + 1),
            "-n".to_owned(),
            title.to_owned(),
        ];
        if let Some(cwd) = cwd {
            create.push("-c".to_owned());
            create.push(cwd.display().to_string());
        }
        create.push("--".to_owned());
        create.push(command);
        let out = self.run_checked(&create)?;
        let (id, index) = out
            .trim()
            .split_once('|')
            .and_then(|(id, index)| Some((id.to_owned(), index.parse::<u32>().ok()?)))
            .ok_or_else(|| TmuxError::Command {
                args: create.clone(),
                status: Some(0),
                stderr: "tmux new-window returned an unexpected window id".to_owned(),
            })?;
        for (option, value) in [(MANAGED_TAG, "1"), (OVERFLOW_TAG, "1"), ("remain-on-exit", "off")] {
            if let Err(error) = self.set_window_flag(&id, option, value) {
                // A process that exits at once takes its window with it; nothing is left behind.
                if matches!(&error, TmuxError::Command { stderr, .. } if stderr.contains("no such window")) {
                    break;
                }
                let _ = self.execute(&args(&["kill-window", "-t", &id]));
                return Err(error);
            }
        }
        Ok(SlotWindow {
            window_id: id,
            window_index: index,
        })
    }

    /// Read back a managed window by its immutable id, when it still exists in the session.
    pub fn managed_window_state(&self, window_id: &str) -> Result<Option<ManagedWindowState>, TmuxError> {
        require_window_id(window_id)?;
        Ok(self
            .list_managed()?
            .into_iter()
            .map(|listed| listed.state)
            .find(|state| state.window_id == window_id))
    }

    /// Whether the window exists and carries `@stackspirit=1`.
    pub fn is_managed_window(&self, window_id: &str) -> Result<bool, TmuxError> {
        Ok(self.managed_window_state(window_id)?.is_some_and(|state| state.tagged))
    }

    /// Kill a managed window.
    pub fn kill_managed_window(&self, window_id: &str) -> Result<(), TmuxError> {
        require_window_id(window_id)?;
        let listed = self
            .list_managed()?
            .into_iter()
            .find(|listed| listed.state.window_id == window_id)
            .ok_or_else(|| TmuxError::WindowNotFound {
                session: MANAGED_SESSION.to_owned(),
                name: window_id.to_owned(),
            })?;
        if !listed.state.tagged {
            return Err(TmuxError::NotTagged {
                session: MANAGED_SESSION.to_owned(),
                name: window_id.to_owned(),
            });
        }
        self.run_checked(&args(&["kill-window", "-t", window_id])).map(|_| ())
    }

    /// Scrollback line count of the pane in `window_id` (used to prove `clear-history`).
    pub fn window_history_size(&self, window_id: &str) -> Result<u32, TmuxError> {
        require_window_id(window_id)?;
        let out = self.run_checked(&args(&["display-message", "-p", "-t", window_id, "#{history_size}"]))?;
        Ok(out.trim().parse().unwrap_or(0))
    }

    /// Visible text of the pane in `window_id` (display only).
    pub fn window_screen(&self, window_id: &str) -> Result<String, TmuxError> {
        require_window_id(window_id)?;
        self.run_checked(&args(&["capture-pane", "-p", "-t", window_id]))
    }

    /// The argv that attaches a client to `window_id` inside `session`.
    ///
    /// `env -u TMUX -u TMUX_PANE TMUX_TMPDIR=<dir> tmux -L <socket> attach-session [-r] -t <session> ;
    /// select-window -t <window_id>`.
    pub fn attach_window_argv(&self, session: &str, window_id: &str, readonly: bool) -> Result<Vec<String>, TmuxError> {
        require_window_id(window_id)?;
        let mut argv = self.attach_argv(session);
        if readonly {
            // `attach-session -t` is the last pair; insert `-r` right after the verb.
            if let Some(at) = argv.iter().position(|item| item == "attach-session") {
                argv.insert(at + 1, "-r".to_owned());
            }
        }
        argv.push(";".to_owned());
        argv.push("select-window".to_owned());
        argv.push("-t".to_owned());
        argv.push(window_id.to_owned());
        Ok(argv)
    }

    fn slot_window(&self, slot_index: u32) -> Result<SlotWindow, TmuxError> {
        let listed = self.list_managed()?;
        let found = listed
            .into_iter()
            .find(|w| w.state.window_index == slot_index)
            .ok_or_else(|| TmuxError::WindowNotFound {
                session: MANAGED_SESSION.to_owned(),
                name: slot_index.to_string(),
            })?;
        if !found.state.tagged {
            return Err(TmuxError::NotTagged {
                session: MANAGED_SESSION.to_owned(),
                name: slot_index.to_string(),
            });
        }
        Ok(SlotWindow {
            window_id: found.state.window_id,
            window_index: slot_index,
        })
    }
}
