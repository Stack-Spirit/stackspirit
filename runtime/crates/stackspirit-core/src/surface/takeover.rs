//! Takeover of a session from another surface.
//! Spec: `docs/design/v0.2/home-and-surfaces.md` §7.3.
//!
//! The lease row moves first, so the old surface is cut off immediately: its ingest
//! writer compares its token with the shared row on every line/heartbeat and emits
//! `IngestAck::LeaseRevoked`. When the session already has an executor, the existing
//! switch protocol drains the old run, interrupts it after five seconds, writes a capsule
//! and seeds the new surface. A session that has never attached an executor gets the note
//! and, when it already has context, a queued capsule; there is no switch target.

use stackspirit_protocol::{
    ExecutorRef, Lease, SessionId, Surface, SwitchReason, SwitchRequest, TakeoverReport, Timestamp, new_lease_token,
};
use stackspirit_store::Store;

use crate::CoreError;
use crate::deps::Deps;
use crate::session::service::SessionService;

use super::lease::{
    TakeoverConfirmation, append_note, clock_time, stop_notice, surface_kind_name, takeover_confirmation,
};

/// How long a takeover lets the old surface's turn drain before interrupting it.
pub const TAKEOVER_DRAIN_SECS: u64 = 5;

/// Takes the session over for `target`.
pub fn takeover(
    deps: &Deps,
    store: &Store,
    session: &SessionId,
    target: &Surface,
    now: Timestamp,
) -> Result<TakeoverReport, CoreError> {
    Ok(takeover_inner(deps, store, session, target, now)?.0)
}

/// Takes the session over, enforcing the activity-aware confirmation rule.
///
/// A live idle owner needs one confirmation (the caller asked); a live owner that is mid-turn
/// needs `acknowledge_running` as well, otherwise the takeover is refused and changes nothing.
/// Callers that have already asked the person twice pass `true`; [`takeover`] itself never
/// refuses.
pub fn takeover_confirmed(
    deps: &Deps,
    store: &Store,
    session: &SessionId,
    target: &Surface,
    now: Timestamp,
    acknowledge_running: bool,
) -> Result<TakeoverReport, CoreError> {
    if takeover_confirmation(store, session, now)? == TakeoverConfirmation::Extra && !acknowledge_running {
        let owner = store.session_owner(session, now)?;
        let who = owner
            .as_ref()
            .map(|owner| owner.label.clone().unwrap_or_else(|| owner.holder.clone()))
            .unwrap_or_default();
        return Err(CoreError::Refused(format!(
            "{who} is running a turn; confirm again to take the session over and stop it"
        )));
    }
    takeover(deps, store, session, target, now)
}

/// Takes the session over and also returns the inserted lease.
///
/// [`crate::surface::LeaseGuard::acquire`] uses the returned row instead of re-reading the
/// lease afterwards, which would let a second concurrent takeover make the guard adopt
/// another surface's token.
pub(crate) fn takeover_inner(
    deps: &Deps,
    store: &Store,
    session: &SessionId,
    target: &Surface,
    now: Timestamp,
) -> Result<(TakeoverReport, Lease), CoreError> {
    let row = store
        .session(session)?
        .ok_or_else(|| CoreError::NotFound(format!("session {session}")))?;
    store.upsert_surface(target)?;

    let previous = store.lease(session)?;
    let lease = Lease {
        session_id: session.clone(),
        surface_id: Some(target.id.clone()),
        surface_kind: target.kind,
        node: target.node.clone(),
        holder: target.holder.clone(),
        token: new_lease_token(),
        acquired_at: now,
        heartbeat_at: now,
    };
    let replaced = store.take_lease(&lease)?.or(previous);

    let Some(previous) = replaced else {
        // No old surface: this is a first attach, not a takeover.
        append_note(
            deps,
            store,
            session,
            format!(
                "surface {} ({}) attached",
                surface_kind_name(target.kind),
                target.holder
            ),
        )?;
        return Ok((
            TakeoverReport {
                previous: None,
                drained: false,
                capsule_id: None,
            },
            lease,
        ));
    };

    let active = row.state == stackspirit_protocol::SessionState::Running
        || store
            .open_runs()?
            .iter()
            .any(|run| run.session_id.as_ref() == Some(session));
    let has_events = row.last_seq > 0;
    let mut drained = false;
    let mut capsule_id = None;

    // One note per takeover: the old and new holder, when, and the new owner's mode and
    // epoch; the same text starts with the `ownership_conflict` stop notice every fenced
    // surface receives.
    let notice = match store.session_owner(session, now)? {
        Some(owner) => stop_notice(&owner),
        None => "ownership_conflict: session taken over".to_owned(),
    };
    let note = format!(
        "taken over by {} at {} from {} ({notice})",
        target.holder,
        clock_time(now, deps.config.node.tz_offset_minutes),
        previous.holder
    );

    // Write the note before the switch capsule whenever no runner holds the log lock.
    // An inactive session's switch then builds a capsule that already covers this note.
    // During an active turn the runner or ingest writer owns the single-writer log;
    // the note waits until the switch and the revocation release it, and a coalesced
    // capsule covers it afterwards.
    let mut note_seq = if active {
        None
    } else {
        match append_note(deps, store, session, note.clone()) {
            Ok(()) => Some(store.require_session(session)?.last_seq),
            Err(CoreError::Store(stackspirit_store::StoreError::Locked { .. })) => None,
            Err(error) => return Err(error),
        }
    };

    if let Some(executor) = row.executor.clone() {
        // The switch target is the takeover target's node, not the session row's log
        // owner. A local target needs no node row; a remote target is named explicitly so
        // the switch probes it over SSH.
        let to_node = if target.node == deps.node {
            None
        } else {
            Some(target.node.clone())
        };
        let switched = SessionService::new(deps.clone()).switch(&SwitchRequest {
            session_id: session.clone(),
            to: ExecutorRef {
                executor,
                node: to_node,
            },
            reason: SwitchReason::Takeover,
            drain_secs: TAKEOVER_DRAIN_SECS,
        })?;
        drained = active;
        capsule_id = switched.capsule_id;
    }

    if note_seq.is_none() {
        append_note(deps, store, session, note)?;
        note_seq = Some(store.require_session(session)?.last_seq);
    }

    // A session without an executor still has context to hand off. Queue the same
    // single-flight capsule the dispatch path uses, targeting the note just written.
    if has_events {
        let target_seq = note_seq.unwrap_or_default();
        let covered = store
            .latest_capsule(session)?
            .is_some_and(|capsule| capsule.at_seq >= target_seq);
        if !covered {
            crate::agent::dispatch::spawn_takeover_capsule(deps, session, target_seq);
        }
    }

    Ok((
        TakeoverReport {
            previous: Some(previous.holder),
            drained,
            capsule_id,
        },
        lease,
    ))
}

/// Returns a short human notice for a takeover, used by chat and tests.
pub fn notice(by: &str, at: Timestamp, tz_offset_minutes: i32) -> String {
    format!(
        "Taken over by {} at {}. This surface is now read-only (follow mode).",
        by,
        clock_time(at, tz_offset_minutes)
    )
}

/// Error code for a takeover that needs `stop_active: true` first.
pub const ACTIVE_TURN_REQUIRES_STOP: &str = "active_turn_requires_stop";
/// Error code for a takeover refused because the mid-turn owner cannot be stopped remotely.
pub const ACTIVE_TURN_NOT_STOPPABLE: &str = "active_turn_not_stoppable";

/// Returns whether StackSpirit can cleanly abort a turn running on `kind` from the home.
///
/// OpenCode hosts, the StackSpirit surfaces and Claude Code run under a StackSpirit-managed
/// executor, so the takeover switch can drain and interrupt them. External MCP desktop
/// clients (Antigravity, Claude Desktop, Cursor, a bare MCP server) run the turn themselves.
pub fn is_remotely_stoppable(kind: stackspirit_protocol::SurfaceKind) -> bool {
    use stackspirit_protocol::SurfaceKind as K;
    matches!(
        kind,
        K::Opencode
            | K::OpencodeDesktop
            | K::OpencodeCli
            | K::OpencodeWeb
            | K::Chat
            | K::Desktop
            | K::DesktopUi
            | K::ClaudeCode
    )
}

/// What a takeover must do about the current owner's turn.
#[derive(Debug, Clone, PartialEq)]
pub enum ActiveTurnGate {
    /// No live owner is mid-turn: acquire immediately.
    Clear,
    /// The owner is mid-turn and can be stopped; the caller must pass `stop_active`.
    Stoppable {
        /// Human-facing owner name.
        owner: String,
    },
    /// The owner is mid-turn on a surface that cannot be stopped remotely.
    NotStoppable {
        /// Human-facing owner name.
        owner: String,
    },
}

/// Classifies the current owner of `session` for a takeover at `now`.
pub fn active_turn_gate(store: &Store, session: &SessionId, now: Timestamp) -> Result<ActiveTurnGate, CoreError> {
    if takeover_confirmation(store, session, now)? != TakeoverConfirmation::Extra {
        return Ok(ActiveTurnGate::Clear);
    }
    let Some(owner) = store.session_owner(session, now)? else {
        return Ok(ActiveTurnGate::Clear);
    };
    let name = owner.label.clone().unwrap_or_else(|| owner.holder.clone());
    Ok(if is_remotely_stoppable(owner.kind) {
        ActiveTurnGate::Stoppable { owner: name }
    } else {
        ActiveTurnGate::NotStoppable { owner: name }
    })
}

/// Returns the typed `(code, message)` refusal for a gate that blocks takeover, if any.
pub fn active_turn_refusal(gate: &ActiveTurnGate, stop_active: bool) -> Option<(&'static str, String)> {
    match gate {
        ActiveTurnGate::Clear => None,
        ActiveTurnGate::Stoppable { .. } if stop_active => None,
        ActiveTurnGate::Stoppable { owner } => Some((
            ACTIVE_TURN_REQUIRES_STOP,
            format!(
                "{owner} is mid-turn; call session_resume again with takeover: true and stop_active: true \
                 to abort that turn cleanly, wait for it to stop, and acquire the session"
            ),
        )),
        ActiveTurnGate::NotStoppable { owner } => Some((
            ACTIVE_TURN_NOT_STOPPABLE,
            format!(
                "{owner} is mid-turn on a surface StackSpirit cannot stop remotely; finish or stop the \
                 turn on that surface first, then call session_resume with takeover: true"
            ),
        )),
    }
}

/// Error code for a `stop_active` takeover whose old turn did not stop in time.
pub const ACTIVE_TURN_NOT_STOPPED: &str = "active_turn_not_stopped";
/// How long a `stop_active` takeover waits for the old turn to stop before failing.
pub const TAKEOVER_STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Poll interval while waiting for an aborted turn to stop.
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Aborts the session's running turn and waits until it is no longer `Running`.
///
/// Signals the process group of every open run of `session` (SIGINT first, SIGTERM after a
/// third of `timeout`, SIGKILL after two thirds), then polls until the session state is not
/// `Running` and no run row is open. Returns `Ok(true)` once stopped and `Ok(false)` when
/// `timeout` passed first; the caller must then refuse the takeover and not take the lease.
pub fn stop_active_turn(store: &Store, session: &SessionId, timeout: std::time::Duration) -> Result<bool, CoreError> {
    use stackspirit_adapters::proc::{Signal, signal_group};
    let start = std::time::Instant::now();
    let mut stage = 0u8;
    loop {
        let row = store.require_session(session)?;
        let open: Vec<_> = store
            .open_runs()?
            .into_iter()
            .filter(|run| run.session_id.as_ref() == Some(session))
            .collect();
        if row.state != stackspirit_protocol::SessionState::Running && open.is_empty() {
            return Ok(true);
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return Ok(false);
        }
        let wanted = if elapsed * 3 >= timeout * 2 {
            3
        } else if elapsed * 3 >= timeout {
            2
        } else {
            1
        };
        if wanted > stage {
            stage = wanted;
            let signal = match wanted {
                1 => Signal::Int,
                2 => Signal::Term,
                _ => Signal::Kill,
            };
            for pid in open.iter().filter_map(|run| run.pid) {
                // A process that is already gone is the outcome we want.
                let _ = signal_group(pid, signal);
            }
        }
        // Bound: the `timeout` check above.
        std::thread::sleep(STOP_POLL);
    }
}

#[cfg(test)]
mod active_turn_tests {
    use super::*;
    use stackspirit_protocol::SurfaceKind;

    #[test]
    fn stoppable_kinds_are_opencode_and_stackspirit_surfaces_only() {
        assert!(is_remotely_stoppable(SurfaceKind::OpencodeDesktop));
        assert!(is_remotely_stoppable(SurfaceKind::Opencode));
        for kind in [
            SurfaceKind::Antigravity,
            SurfaceKind::ClaudeDesktop,
            SurfaceKind::Cursor,
            SurfaceKind::Mcp,
        ] {
            assert!(!is_remotely_stoppable(kind), "{kind:?}");
        }
    }

    #[test]
    fn gate_refusals_are_typed() {
        let stoppable = ActiveTurnGate::Stoppable {
            owner: "OpenCode".into(),
        };
        assert_eq!(
            active_turn_refusal(&stoppable, false).map(|r| r.0),
            Some(ACTIVE_TURN_REQUIRES_STOP)
        );
        assert!(active_turn_refusal(&stoppable, true).is_none());
        let external = ActiveTurnGate::NotStoppable {
            owner: "Antigravity".into(),
        };
        assert_eq!(
            active_turn_refusal(&external, true).map(|r| r.0),
            Some(ACTIVE_TURN_NOT_STOPPABLE)
        );
        assert!(active_turn_refusal(&ActiveTurnGate::Clear, false).is_none());
    }
}
