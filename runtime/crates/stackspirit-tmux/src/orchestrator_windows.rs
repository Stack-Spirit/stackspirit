//! Terminal views for long-lived orchestrator app servers.
//!
//! An orchestrator is an app server, not a worker run. It must never occupy a worker slot
//! `1..N` of the `stackspirit` session and must never change that numbering. When an orchestrator
//! needs a terminal view it gets its own session, [`ORCHESTRATOR_SESSION`], with one window per
//! orchestrator named `o:<name>`. Each window is tagged `@orchestrator=1` (and `@stackspirit=1`
//! so the shared cleanup and ownership checks still recognise it) and runs with
//! `remain-on-exit off`, so it disappears when the app exits instead of lingering like a finished
//! worker slot.
//!
//! Nothing here touches the `stackspirit` session, so `ensure_slots`, `assign_slot` and the
//! overflow windows behave exactly as before. Nothing here types into a pane.

use std::path::Path;

use crate::error::TmuxError;
use crate::quote::window_command;
use crate::slots::{MANAGED_SESSION, MANAGED_TAG, SlotWindow};
use crate::tmux::Tmux;

/// Name of the dedicated session that holds orchestrator windows.
pub const ORCHESTRATOR_SESSION: &str = "stackspirit-orchestrators";
/// Window option that marks an orchestrator window.
pub const ORCHESTRATOR_TAG: &str = "@orchestrator";
/// Prefix of every orchestrator window name.
pub const ORCHESTRATOR_WINDOW_PREFIX: &str = "o:";

const LIST_FORMAT: &str = "#{window_id}|#{window_index}|#{window_name}|#{@orchestrator}";

/// Returns the window name `o:<name>` for an orchestrator, validating `name`.
pub fn orchestrator_window_name(name: &str) -> Result<String, TmuxError> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid {
        return Err(TmuxError::InvalidName {
            kind: "orchestrator name",
            value: name.to_owned(),
        });
    }
    Ok(format!("{ORCHESTRATOR_WINDOW_PREFIX}{name}"))
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

struct Listed {
    window: SlotWindow,
    name: String,
    tagged: bool,
}

fn parse_listing(line: &str) -> Option<Listed> {
    let fields: Vec<&str> = line.split('|').collect();
    if fields.len() != 4 {
        return None;
    }
    Some(Listed {
        window: SlotWindow {
            window_id: fields[0].to_owned(),
            window_index: fields[1].parse().ok()?,
        },
        name: fields[2].to_owned(),
        tagged: fields[3] == "1",
    })
}

impl Tmux {
    fn list_orchestrator_windows_raw(&self) -> Result<Vec<Listed>, TmuxError> {
        let list = vec![
            "list-windows".to_owned(),
            "-t".to_owned(),
            format!("={ORCHESTRATOR_SESSION}"),
            "-F".to_owned(),
            LIST_FORMAT.to_owned(),
        ];
        let output = self.execute(&list)?;
        if !output.status.success() {
            if self.session_exists_raw(ORCHESTRATOR_SESSION)? {
                return Err(Self::command_error(&list, &output));
            }
            return Ok(Vec::new());
        }
        Ok(output.stdout.lines().filter_map(parse_listing).collect())
    }

    /// Lists the tagged orchestrator windows as `(orchestrator name, window)`.
    pub fn list_orchestrator_windows(&self) -> Result<Vec<(String, SlotWindow)>, TmuxError> {
        Ok(self
            .list_orchestrator_windows_raw()?
            .into_iter()
            .filter(|listed| listed.tagged)
            .filter_map(|listed| {
                let name = listed.name.strip_prefix(ORCHESTRATOR_WINDOW_PREFIX)?.to_owned();
                Some((name, listed.window))
            })
            .collect())
    }

    /// Opens (or returns the existing) terminal view window `o:<name>` for one orchestrator.
    ///
    /// The window lives in [`ORCHESTRATOR_SESSION`], never in the worker session, so worker slot
    /// numbers are unaffected. It is tagged `@orchestrator=1` and `@stackspirit=1` and runs with
    /// `remain-on-exit off`. A second call for the same name returns the same window.
    pub fn open_orchestrator_window(
        &self,
        name: &str,
        argv: &[String],
        cwd: Option<&Path>,
    ) -> Result<SlotWindow, TmuxError> {
        let window_name = orchestrator_window_name(name)?;
        Self::check_cwd(cwd)?;
        let command = window_command(argv, &[])?;
        if let Some(found) = self
            .list_orchestrator_windows_raw()?
            .into_iter()
            .find(|listed| listed.name == window_name)
        {
            if !found.tagged {
                return Err(TmuxError::NotTagged {
                    session: ORCHESTRATOR_SESSION.to_owned(),
                    name: window_name,
                });
            }
            return Ok(found.window);
        }
        let mut create = if self.session_exists_raw(ORCHESTRATOR_SESSION)? {
            vec![
                "new-window".to_owned(),
                "-d".to_owned(),
                "-P".to_owned(),
                "-F".to_owned(),
                "#{window_id}|#{window_index}".to_owned(),
                "-t".to_owned(),
                format!("={ORCHESTRATOR_SESSION}:"),
                "-n".to_owned(),
                window_name,
            ]
        } else {
            vec![
                "new-session".to_owned(),
                "-d".to_owned(),
                "-P".to_owned(),
                "-F".to_owned(),
                "#{window_id}|#{window_index}".to_owned(),
                "-s".to_owned(),
                ORCHESTRATOR_SESSION.to_owned(),
                "-n".to_owned(),
                window_name,
            ]
        };
        if let Some(cwd) = cwd {
            create.push("-c".to_owned());
            create.push(cwd.display().to_string());
        }
        create.push("--".to_owned());
        create.push(command);
        let fresh_session = create.first().is_some_and(|verb| verb == "new-session");
        let out = self.run_checked(&create)?;
        if fresh_session {
            self.record_server()?;
        }
        let (id, index) = out
            .trim()
            .split_once('|')
            .and_then(|(id, index)| Some((id.to_owned(), index.parse::<u32>().ok()?)))
            .ok_or_else(|| TmuxError::Command {
                args: create.clone(),
                status: Some(0),
                stderr: "tmux returned an unexpected window id".to_owned(),
            })?;
        for (option, value) in [(ORCHESTRATOR_TAG, "1"), (MANAGED_TAG, "1"), ("remain-on-exit", "off")] {
            if let Err(error) = self.set_option(&id, option, value) {
                // A process that exits at once takes its window with it.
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

    /// Kills one orchestrator window by its immutable id.
    ///
    /// Only a window of [`ORCHESTRATOR_SESSION`] tagged `@orchestrator=1` is killed; a worker
    /// slot or any foreign window is refused.
    pub fn kill_orchestrator_window(&self, window_id: &str) -> Result<(), TmuxError> {
        let valid = window_id.len() > 1
            && window_id.starts_with('@')
            && window_id[1..].bytes().all(|byte| byte.is_ascii_digit());
        if !valid {
            return Err(TmuxError::InvalidName {
                kind: "window id",
                value: window_id.to_owned(),
            });
        }
        let listed = self
            .list_orchestrator_windows_raw()?
            .into_iter()
            .find(|listed| listed.window.window_id == window_id)
            .ok_or_else(|| TmuxError::WindowNotFound {
                session: ORCHESTRATOR_SESSION.to_owned(),
                name: window_id.to_owned(),
            })?;
        if !listed.tagged {
            return Err(TmuxError::NotTagged {
                session: ORCHESTRATOR_SESSION.to_owned(),
                name: window_id.to_owned(),
            });
        }
        debug_assert_ne!(ORCHESTRATOR_SESSION, MANAGED_SESSION);
        self.run_checked(&args(&["kill-window", "-t", window_id])).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_names_are_prefixed_and_validated() {
        assert_eq!(orchestrator_window_name("cloud").expect("valid name"), "o:cloud");
        assert!(orchestrator_window_name("").is_err());
        assert!(orchestrator_window_name("-x").is_err());
        assert!(orchestrator_window_name("a b").is_err());
        assert!(orchestrator_window_name("a:b").is_err());
    }

    #[test]
    fn orchestrator_session_is_separate_from_the_worker_session() {
        assert_ne!(ORCHESTRATOR_SESSION, MANAGED_SESSION);
        assert!(
            !ORCHESTRATOR_WINDOW_PREFIX
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        );
    }
}
