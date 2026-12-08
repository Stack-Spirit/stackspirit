//! In-memory [`WindowManager`] for core and CLI tests.
//!
//! It records sessions, windows and specs and enforces the same safety rules
//! as the real implementation: `stackspirit-` sessions only, validated names, tagged
//! windows only for kills, and no duplicate windows.
//!
//! Spec: `docs/design/crates/stackspirit-tmux.md` §2.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::TmuxError;
use crate::manager::{
    LayoutSpec, WindowInfo, WindowManager, WindowSpec, require_stackspirit_session, require_window_name,
    session_name_for_project,
};

/// In-memory window manager.
#[derive(Debug, Clone, Default)]
pub struct FakeWindows {
    inner: Arc<Mutex<State>>,
}

#[derive(Debug, Clone, Default)]
struct State {
    sessions: BTreeMap<String, Session>,
    killed: Vec<(String, String)>,
    respawned: Vec<(String, String)>,
    next_pid: u32,
    slots: BTreeMap<u32, FakeSlot>,
    next_window_id: u32,
    overflow: Vec<(u32, String)>,
}

/// One fixed slot in the fake managed session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSlot {
    /// Immutable window id such as `@1`.
    pub window_id: String,
    /// Current window title.
    pub title: String,
    /// Command last assigned to the slot; empty while idle.
    pub argv: Vec<String>,
    /// How many times the slot was recycled in place.
    pub assignments: u32,
}

#[derive(Debug, Clone, Default)]
struct Session {
    windows: Vec<Window>,
    next_index: u32,
}

#[derive(Debug, Clone)]
struct Window {
    index: u32,
    name: String,
    spec: WindowSpec,
    tagged: bool,
    active: bool,
    pane_pid: u32,
}

impl FakeWindows {
    /// Create an empty fake manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an untagged window, simulating a foreign window in a `stackspirit-`
    /// session. Invalid names are ignored.
    pub fn untagged_window(&self, session: &str, name: &str) {
        if require_stackspirit_session(session).is_err() || require_window_name(name).is_err() {
            return;
        }
        let mut state = self.state();
        state.sessions.entry(session.to_owned()).or_default();
        push_window(&mut state, session, name, WindowSpec::default(), false);
    }

    /// Window specs for a session, in creation order.
    pub fn specs(&self, session: &str) -> Vec<(String, WindowSpec)> {
        let state = self.state();
        state
            .sessions
            .get(session)
            .map(|s| s.windows.iter().map(|w| (w.name.clone(), w.spec.clone())).collect())
            .unwrap_or_default()
    }

    /// The fixed slots of the fake managed session, by index.
    pub fn slots(&self) -> BTreeMap<u32, FakeSlot> {
        self.state().slots.clone()
    }

    /// Overflow windows opened so far, as `(index, title)`.
    pub fn overflow_windows(&self) -> Vec<(u32, String)> {
        self.state().overflow.clone()
    }

    /// Windows killed so far, as `(session, window name)`, in kill order.
    pub fn killed(&self) -> Vec<(String, String)> {
        self.state().killed.clone()
    }

    /// Windows respawned so far, as `(session, window name)`, in respawn order.
    pub fn respawns(&self) -> Vec<(String, String)> {
        self.state().respawned.clone()
    }

    /// Whether the fake manager still holds this session.
    ///
    /// Real tmux drops a session when its last window dies. Tests use this to assert that
    /// `project archive`/`project rm` called `kill_session` instead of only killing the
    /// windows and leaving an empty session object behind.
    pub fn has_session(&self, session: &str) -> bool {
        self.state().sessions.contains_key(session)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn create_board_session(
        &self,
        session: &str,
        argv: &[String],
        cwd: Option<std::path::PathBuf>,
    ) -> Result<(), TmuxError> {
        if argv.is_empty() {
            return Err(TmuxError::EmptyCommand);
        }
        if let Some(cwd) = &cwd {
            if !cwd.is_dir() {
                return Err(TmuxError::InvalidCwd(cwd.display().to_string()));
            }
        }
        let mut state = self.state();
        state.sessions.entry(session.to_owned()).or_default();
        push_window(
            &mut state,
            session,
            "board",
            WindowSpec {
                argv: argv.to_vec(),
                cwd,
                env: Vec::new(),
            },
            true,
        );
        Ok(())
    }
}

impl WindowManager for FakeWindows {
    fn managed_scope(&self) -> Option<crate::manager::ManagedScope> {
        Some(crate::manager::ManagedScope {
            socket: "fake-socket".to_owned(),
            tmpdir: std::path::PathBuf::from("/fake/tmux"),
            session: crate::slots::MANAGED_SESSION.to_owned(),
        })
    }

    fn ensure_slots(&self, count: u32) -> Result<Vec<crate::slots::SlotWindow>, TmuxError> {
        let mut state = self.state();
        let mut out = Vec::new();
        for slot in 1..=count {
            if !state.slots.contains_key(&slot) {
                state.next_window_id += 1;
                let window_id = format!("@{}", state.next_window_id);
                state.slots.insert(
                    slot,
                    FakeSlot {
                        window_id,
                        title: format!("{slot}:idle"),
                        argv: Vec::new(),
                        assignments: 0,
                    },
                );
            }
            let found = &state.slots[&slot];
            out.push(crate::slots::SlotWindow {
                window_id: found.window_id.clone(),
                window_index: slot,
            });
        }
        Ok(out)
    }

    fn assign_slot(
        &self,
        slot_index: u32,
        title: &str,
        argv: &[String],
        _cwd: Option<&std::path::Path>,
    ) -> Result<crate::slots::SlotWindow, TmuxError> {
        if argv.is_empty() {
            return Err(TmuxError::EmptyCommand);
        }
        let mut state = self.state();
        let Some(slot) = state.slots.get_mut(&slot_index) else {
            return Err(TmuxError::WindowNotFound {
                session: crate::slots::MANAGED_SESSION.to_owned(),
                name: slot_index.to_string(),
            });
        };
        slot.title = title.to_owned();
        slot.argv = argv.to_vec();
        slot.assignments += 1;
        Ok(crate::slots::SlotWindow {
            window_id: slot.window_id.clone(),
            window_index: slot_index,
        })
    }

    fn mark_slot_done(&self, slot_index: u32, title: &str) -> Result<(), TmuxError> {
        let mut state = self.state();
        match state.slots.get_mut(&slot_index) {
            Some(slot) => {
                slot.title = title.to_owned();
                Ok(())
            }
            None => Err(TmuxError::WindowNotFound {
                session: crate::slots::MANAGED_SESSION.to_owned(),
                name: slot_index.to_string(),
            }),
        }
    }

    fn open_overflow_window(
        &self,
        slot_count: u32,
        title: &str,
        argv: &[String],
        _cwd: Option<&std::path::Path>,
    ) -> Result<crate::slots::SlotWindow, TmuxError> {
        if argv.is_empty() {
            return Err(TmuxError::EmptyCommand);
        }
        let mut state = self.state();
        let index = state
            .overflow
            .iter()
            .map(|(i, _)| *i)
            .max()
            .unwrap_or(slot_count)
            .max(slot_count)
            + 1;
        state.next_window_id += 1;
        let window_id = format!("@{}", state.next_window_id);
        state.overflow.push((index, title.to_owned()));
        Ok(crate::slots::SlotWindow {
            window_id,
            window_index: index,
        })
    }

    fn ensure_session(&self, session: &str) -> Result<(), TmuxError> {
        require_stackspirit_session(session)?;
        let mut state = self.state();
        if !state.sessions.contains_key(session) {
            state.sessions.insert(session.to_owned(), Session::default());
            push_window(
                &mut state,
                session,
                "scratch",
                WindowSpec {
                    argv: vec!["sh".to_owned(), "-c".to_owned(), "exec cat".to_owned()],
                    ..WindowSpec::default()
                },
                true,
            );
        }
        Ok(())
    }

    fn new_window(&self, session: &str, name: &str, spec: &WindowSpec) -> Result<(), TmuxError> {
        require_stackspirit_session(session)?;
        require_window_name(name)?;
        if spec.argv.is_empty() {
            return Err(TmuxError::EmptyCommand);
        }
        if let Some(cwd) = &spec.cwd {
            if !cwd.is_dir() {
                return Err(TmuxError::InvalidCwd(cwd.display().to_string()));
            }
        }
        let mut state = self.state();
        let exists = state
            .sessions
            .get(session)
            .is_some_and(|s| s.windows.iter().any(|w| w.name == name));
        if exists {
            return Err(TmuxError::WindowExists {
                session: session.to_owned(),
                name: name.to_owned(),
            });
        }
        state.sessions.entry(session.to_owned()).or_default();
        push_window(&mut state, session, name, spec.clone(), true);
        Ok(())
    }

    fn respawn_window(&self, session: &str, name: &str, spec: &WindowSpec) -> Result<(), TmuxError> {
        require_stackspirit_session(session)?;
        require_window_name(name)?;
        if spec.argv.is_empty() {
            return Err(TmuxError::EmptyCommand);
        }
        if let Some(cwd) = &spec.cwd {
            if !cwd.is_dir() {
                return Err(TmuxError::InvalidCwd(cwd.display().to_string()));
            }
        }
        let mut state = self.state();
        let position = state
            .sessions
            .get(session)
            .and_then(|found| found.windows.iter().position(|window| window.name == name));
        let Some(position) = position else {
            return Ok(());
        };
        let tagged = state
            .sessions
            .get(session)
            .and_then(|found| found.windows.get(position))
            .is_some_and(|window| window.tagged);
        if !tagged {
            return Err(TmuxError::NotTagged {
                session: session.to_owned(),
                name: name.to_owned(),
            });
        }
        let pane_pid = 1000 + state.next_pid;
        state.next_pid += 1;
        let Some(found) = state.sessions.get_mut(session) else {
            return Ok(());
        };
        let Some(window) = found.windows.get_mut(position) else {
            return Ok(());
        };
        window.spec = spec.clone();
        window.pane_pid = pane_pid;
        state.respawned.push((session.to_owned(), name.to_owned()));
        Ok(())
    }

    fn kill_window(&self, session: &str, name: &str) -> Result<(), TmuxError> {
        require_stackspirit_session(session)?;
        require_window_name(name)?;
        let mut state = self.state();
        let Some(found) = state.sessions.get_mut(session) else {
            return Err(TmuxError::WindowNotFound {
                session: session.to_owned(),
                name: name.to_owned(),
            });
        };
        let Some(position) = found.windows.iter().position(|w| w.name == name) else {
            return Err(TmuxError::WindowNotFound {
                session: session.to_owned(),
                name: name.to_owned(),
            });
        };
        if !found.windows[position].tagged {
            return Err(TmuxError::NotTagged {
                session: session.to_owned(),
                name: name.to_owned(),
            });
        }
        let removed = found.windows.remove(position);
        if removed.active {
            if let Some(next) = found.windows.first_mut() {
                next.active = true;
            }
        }
        state.killed.push((session.to_owned(), name.to_owned()));
        Ok(())
    }

    fn kill_session(&self, session: &str) -> Result<(), TmuxError> {
        require_stackspirit_session(session)?;
        let mut state = self.state();
        let untagged = state
            .sessions
            .get(session)
            .and_then(|found| found.windows.iter().find(|window| !window.tagged))
            .map(|window| window.name.clone());
        if let Some(name) = untagged {
            return Err(TmuxError::NotTagged {
                session: session.to_owned(),
                name,
            });
        }
        state.sessions.remove(session);
        Ok(())
    }

    fn list_windows(&self, session: &str) -> Result<Vec<WindowInfo>, TmuxError> {
        require_stackspirit_session(session)?;
        let state = self.state();
        Ok(state
            .sessions
            .get(session)
            .map(|s| {
                s.windows
                    .iter()
                    .map(|w| WindowInfo {
                        index: w.index,
                        name: w.name.clone(),
                        tagged: w.tagged,
                        pane_pid: Some(w.pane_pid),
                        active: w.active,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn window_exists(&self, session: &str, name: &str) -> Result<bool, TmuxError> {
        require_stackspirit_session(session)?;
        require_window_name(name)?;
        let state = self.state();
        Ok(state
            .sessions
            .get(session)
            .is_some_and(|s| s.windows.iter().any(|w| w.name == name)))
    }

    fn ensure_layout(&self, project: &str, spec: &LayoutSpec) -> Result<(), TmuxError> {
        let session = session_name_for_project(project);
        require_stackspirit_session(&session)?;
        let exists = {
            let state = self.state();
            state.sessions.contains_key(&session)
        };
        if !exists {
            self.create_board_session(&session, &spec.board, spec.cwd.clone())?;
        } else {
            if !self.window_exists(&session, "board")? {
                self.new_window(
                    &session,
                    "board",
                    &WindowSpec {
                        argv: spec.board.clone(),
                        cwd: spec.cwd.clone(),
                        env: Vec::new(),
                    },
                )?;
            }
            if self.window_exists(&session, "scratch")? {
                self.kill_window(&session, "scratch")?;
            }
        }
        let windows = [
            ("supervisor", &spec.supervisor),
            ("planner", &spec.planner),
            ("keeper", &spec.keeper),
            ("inbox", &spec.inbox),
        ];
        for (name, argv) in windows {
            if !self.window_exists(&session, name)? {
                self.new_window(
                    &session,
                    name,
                    &WindowSpec {
                        argv: argv.clone(),
                        cwd: spec.cwd.clone(),
                        env: Vec::new(),
                    },
                )?;
            }
        }
        Ok(())
    }
}

fn push_window(state: &mut State, session_name: &str, name: &str, spec: WindowSpec, tagged: bool) {
    let pane_pid = 1000 + state.next_pid;
    state.next_pid += 1;
    let session = state.sessions.entry(session_name.to_owned()).or_default();
    let index = session.next_index;
    session.next_index += 1;
    let active = session.windows.is_empty();
    session.windows.push(Window {
        index,
        name: name.to_owned(),
        spec,
        tagged,
        active,
        pane_pid,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::WindowManager;

    fn sleep_spec() -> WindowSpec {
        WindowSpec {
            argv: vec!["sleep".to_owned(), "30".to_owned()],
            ..WindowSpec::default()
        }
    }

    #[test]
    fn fake_enforces_same_rules() {
        let fake = FakeWindows::new();
        fake.ensure_session("stackspirit-demo").unwrap();
        fake.new_window("stackspirit-demo", "job-1", &sleep_spec()).unwrap();

        assert!(matches!(
            fake.new_window("other", "job-2", &sleep_spec()),
            Err(TmuxError::ForeignSession(_))
        ));
        assert!(matches!(
            fake.new_window("stackspirit-demo", "bad name", &sleep_spec()),
            Err(TmuxError::InvalidName { .. })
        ));
        assert!(matches!(
            fake.new_window("stackspirit-demo", "job-1", &sleep_spec()),
            Err(TmuxError::WindowExists { .. })
        ));
        assert!(matches!(
            fake.new_window("stackspirit-demo", "job-empty", &WindowSpec::default()),
            Err(TmuxError::EmptyCommand)
        ));

        let windows = fake.list_windows("stackspirit-demo").unwrap();
        assert!(windows.iter().all(|w| w.tagged));
        assert!(windows.iter().any(|w| w.name == "job-1"));

        fake.untagged_window("stackspirit-demo", "foreign");
        assert!(matches!(
            fake.kill_window("stackspirit-demo", "foreign"),
            Err(TmuxError::NotTagged { .. })
        ));
        assert!(fake.window_exists("stackspirit-demo", "foreign").unwrap());

        fake.kill_window("stackspirit-demo", "job-1").unwrap();
        assert_eq!(fake.killed(), vec![("stackspirit-demo".to_owned(), "job-1".to_owned())]);
        assert!(!fake.window_exists("stackspirit-demo", "job-1").unwrap());
    }

    #[test]
    fn fake_kill_session_removes_the_session_and_refuses_untagged_windows() {
        let fake = FakeWindows::new();
        let spec = LayoutSpec {
            board: vec!["sleep".to_owned(), "30".to_owned()],
            supervisor: vec!["sleep".to_owned(), "30".to_owned()],
            planner: vec!["sleep".to_owned(), "30".to_owned()],
            keeper: vec!["sleep".to_owned(), "30".to_owned()],
            inbox: vec!["sleep".to_owned(), "30".to_owned()],
            cwd: None,
        };
        fake.ensure_layout("demo", &spec).expect("layout");
        assert!(fake.has_session("stackspirit-demo"));
        fake.kill_session("stackspirit-demo").expect("kill session");
        assert!(!fake.has_session("stackspirit-demo"), "the session object is gone");
        assert!(fake.list_windows("stackspirit-demo").unwrap().is_empty());

        // A foreign untagged window blocks the session kill and survives.
        fake.ensure_layout("demo", &spec).expect("layout again");
        fake.untagged_window("stackspirit-demo", "foreign");
        assert!(matches!(
            fake.kill_session("stackspirit-demo"),
            Err(TmuxError::NotTagged { .. })
        ));
        assert!(fake.has_session("stackspirit-demo"));
        assert!(fake.window_exists("stackspirit-demo", "foreign").unwrap());

        // A missing session is a no-op.
        fake.kill_session("stackspirit-absent").expect("missing session");
    }

    #[test]
    fn fake_respawn_replaces_only_the_named_tagged_window() {
        let fake = FakeWindows::new();
        fake.ensure_session("stackspirit-demo").unwrap();
        fake.new_window("stackspirit-demo", "board", &sleep_spec()).unwrap();
        fake.new_window("stackspirit-demo", "job-keep", &sleep_spec()).unwrap();
        let before = fake.list_windows("stackspirit-demo").unwrap();
        let board_pid = before.iter().find(|window| window.name == "board").unwrap().pane_pid;

        let replacement = WindowSpec {
            argv: vec!["stackspirit".to_owned(), "__window".to_owned(), "board".to_owned()],
            ..WindowSpec::default()
        };
        fake.respawn_window("stackspirit-demo", "board", &replacement).unwrap();
        assert_eq!(
            fake.respawns(),
            vec![("stackspirit-demo".to_owned(), "board".to_owned())]
        );
        let specs = fake.specs("stackspirit-demo");
        assert_eq!(
            specs.iter().find(|(name, _)| name == "board").unwrap().1,
            replacement,
            "the named window runs the replacement command"
        );
        assert_eq!(
            specs.iter().find(|(name, _)| name == "job-keep").unwrap().1,
            sleep_spec(),
            "other windows keep their command"
        );
        let after = fake.list_windows("stackspirit-demo").unwrap();
        assert_ne!(
            after.iter().find(|window| window.name == "board").unwrap().pane_pid,
            board_pid,
            "the named window got a new pane process"
        );
        assert_eq!(
            after.iter().find(|window| window.name == "job-keep").unwrap().pane_pid,
            before.iter().find(|window| window.name == "job-keep").unwrap().pane_pid,
            "other windows keep their pane process"
        );

        // Missing sessions and windows are no-ops.
        fake.respawn_window("stackspirit-demo", "missing", &replacement)
            .unwrap();
        fake.respawn_window("stackspirit-absent", "board", &replacement)
            .unwrap();
        assert_eq!(fake.respawns().len(), 1);

        // An untagged window is not ours to restart.
        fake.untagged_window("stackspirit-demo", "foreign");
        assert!(matches!(
            fake.respawn_window("stackspirit-demo", "foreign", &replacement),
            Err(TmuxError::NotTagged { .. })
        ));
    }

    #[test]
    fn fake_layout_rejects_bad_cwd() {
        let fake = FakeWindows::new();
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let spec = LayoutSpec {
            board: vec!["sleep".to_owned(), "30".to_owned()],
            supervisor: vec!["sleep".to_owned(), "30".to_owned()],
            planner: vec!["sleep".to_owned(), "30".to_owned()],
            keeper: vec!["sleep".to_owned(), "30".to_owned()],
            inbox: vec!["sleep".to_owned(), "30".to_owned()],
            cwd: Some(missing),
        };
        assert!(matches!(
            fake.ensure_layout("bad-cwd", &spec),
            Err(TmuxError::InvalidCwd(_))
        ));
        assert!(fake.list_windows("stackspirit-bad-cwd").unwrap().is_empty());
    }
}
