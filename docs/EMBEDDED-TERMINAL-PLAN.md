# Embedded terminal (shipped architecture)

Status: implemented in the desktop app and the runtime (`ss-229` PTY and xterm, `ss-230`
takeover/resume/release, `ss-231` verification). This document describes what the code does
today. It is **not** a claim of owner verification: the macOS smoke of the embedded terminal
against a live server is still unrun (see [`OWNER-VERIFICATION.md`](OWNER-VERIFICATION.md)).
The hermetic suites in §6 use fakes only.

Audience: the desktop, bridge and runtime jobs that touch **Open session**, and the owner.

## 1. What the owner sees

**Open session** on a worker opens a full-height terminal in the main pane
(`packages/spirit-ui/src/next/WorkerTerminalView.tsx`): a thin header bar (job, executor
badge, `Slot #N` or `Overflow #N` pill, state, buttons) above a real `xterm.js` emulator
that fills the rest of the pane. There is no stacked event list.

| Session state | Terminal | Buttons |
| --- | --- | --- |
| Live automated worker | Streams the worker's tmux window, **read-only** (`Live · Read-only`) | **Take over in terminal**, Copy SSH command |
| Held by you | Same window, **writable** (`Interactive · You have control`) | **Release**, Copy SSH command |
| Finished (window gone or reused) | Terminal-style **replay** of the durable session log in the same pane (`Finished`) | **Resume in terminal** |

## 2. Server windows: fixed slots and overflow

One managed tmux server per node (session `stackspirit`, `base-index 1`,
`history-limit 20000`), implemented in `runtime/crates/stackspirit-tmux/src/slots.rs`.

- **Fixed slots `1..N`** (`N = node.max_workers`). `ensure_slots(N)` creates the windows
  once; each is tagged `@stackspirit=1` and has `remain-on-exit on`, so the final screen of
  a finished job stays visible. Automated workers use slots only and never `N+1…`.
- **In-place reuse.** When the next job claims a slot, `assign_slot` runs
  `clear-history` and then `respawn-pane -k` in the same window (id and index are
  unchanged), so scrollback from the previous job cannot bleed into the new one.
- **Overflow `N+1…`.** A human *Resume in terminal* when every slot hosts an automated
  worker (or is held by another human) opens an overflow window above the slots. It is
  tagged `@stackspirit=1` and `@overflow=1` and runs with `remain-on-exit off`, so it
  **closes by itself when its process exits**; `Release` closes it explicitly.
- Every window is addressed by its immutable window id, never by name guessing, and a
  window must carry the `@stackspirit` tag before the runtime attaches to or kills it.

### Orchestrators never use worker slots

An orchestrator is a long-lived app server, not a worker run. It never occupies a slot `1..N`
and never changes that numbering. A terminal view of one gets its own namespace, implemented in
`runtime/crates/stackspirit-tmux/src/orchestrator_windows.rs`:

- session `stackspirit-orchestrators` (never `stackspirit`);
- one window per orchestrator named `o:<name>`, tagged `@orchestrator=1` (and `@stackspirit=1`
  so the shared ownership checks still apply);
- `remain-on-exit off`, so the window closes when the app exits instead of lingering like a
  finished worker slot.

The worker-slot behaviour above is unchanged.

App lifecycle (ss-243, `4db9743c`): a normal agent shutdown no longer terminates the
orchestrator app process groups, so orchestrators keep running across an agent restart. On
startup the agent adopts marked live orchestrator hosts, marks hosts with no live process
stopped, and reaps marked processes nobody claims. A forced stop still reaps. Owner live
verification of this lifecycle has not been done.

## 3. SQLite `session_terminals`

`runtime/crates/stackspirit-store/src/repo_terminals.rs` (DDL in `db.rs`, additive table):

`session_id` (PK, cascades with the session), `run_id`, `node`, `slot_index` (`NULL` for an
overflow window), `tmux_socket`, `tmux_tmpdir`, `tmux_session`, `tmux_window_id`,
`window_index`, `mode` (`watch` or `interactive`), `updated_at`.

Dispatch writes a `watch` row when a worker takes a slot. `terminal takeover` and
`terminal resume` flip it to `interactive`; `terminal release` deletes it. The row is the
only way a client finds a window. `stackspirit terminal info <session> --json` reports
ids, indexes and booleans only (`session_id`, `node`, `slot_index`, `window_index`,
`mode`, `alive`, `can_takeover`, `can_resume`, `attach_hint`); socket paths and the tmux
directory are never printed.

## 4. Desktop: `portable-pty` + `xterm.js`

- **Core** (`crates/spirit-core/src/terminal/pty.rs`): `TerminalManager` spawns
  `stackspirit terminal attach <session> --readonly|--interactive` inside a `portable-pty`,
  directly for a local session or through `ssh -tt` for the connected server. Argv only,
  validated session id, never a local shell. Output is read in chunks, handed over a
  bounded channel (64 chunks, so a slow renderer back-pressures the PTY instead of growing
  memory) and emitted as base64 `TerminalEvent::Data`/`Exit`. At most 16 live terminals;
  dimensions `1..=1000`; writes are capped at 64 KiB.
- **Read-only is enforced twice:** `--readonly` makes tmux ignore input, and
  `TerminalManager::write` rejects every byte of a `ReadOnly` terminal with `refused`. The
  xterm `onData` hook also forwards nothing unless the PTY was opened interactive.
- **Tauri** (`apps/spirit-desktop/src-tauri/src/commands/terminal.rs`): `terminal_info`,
  `terminal_open`, `terminal_write`, `terminal_resize`, `terminal_close`,
  `terminal_handoff`, plus the `spirit://terminal` event. `close_all` runs at app exit.
- **UI** (`SpiritBridge.terminal` and `.terminalHandoff`, `WorkerTerminalView.tsx`): xterm
  with the Meadow palette, fit and web-links addons (WebGL when available). Resizes are
  forwarded so `SIGWINCH` reaches remote tmux. Leaving the view closes the PTY.
  Everything goes through `SpiritBridge`, so the Web app can reuse it later.

## 5. Take over, resume, release, and the ASIF transcript sync

Implemented in `runtime/crates/stackspirit-core/src/surface/terminal_handoff.rs`, exposed as
`stackspirit terminal takeover|resume|release <session> --json`, and run by the desktop
through `terminal_handoff`. After each call the renderer reopens its PTY in the new mode.

- **Take over in terminal** (live worker): the cancel token fires, the lease moves to a
  `terminal` surface (which revokes the automated writer and drains a supervised run), the
  runtime waits up to 2 s for the headless run to exit, then respawns the session's own
  slot with the stock CLI at its native id: `claude --resume <native_id>`,
  `opencode --session <native_id>`, or a fresh CLI when the session has no native id (a
  session without a known harness opens `$SHELL`). It takes effect immediately; there is
  no queue.
- **Resume in terminal** (finished session): refused while a run is still open. Picks the
  first slot that is neither busy with a worker nor held interactively by another session
  and respawns it; with none idle it opens the `N+1…` overflow window. The lease moves to
  the terminal surface the same way.
- **Release**: while the terminal still owns the session (so the owner fence passes) the
  runtime reads the CLI's own transcript (Claude Code JSONL under the Claude config
  directory, `opencode export <id>` for opencode), records the native id, and appends the
  new turns to the session log (`session_events`, ASIF) through `mirror_entries`, which is
  idempotent on the app-side entry id: releasing the same transcript again adds nothing
  and reports the entries as `duplicates`. Then it drops the lease and frees the window: a
  slot is respawned as an idle `cat` titled `<slot>:idle`, an overflow window is killed,
  and the `session_terminals` row is deleted. If the transcript cannot be read, the lease
  and window are still released and `note` says why.
- A session with no native transcript (no harness) syncs nothing; that is reported, not an
  error.

Honest limits: nothing here types into a pane programmatically; ingestion is by transcript
file, not by screen scraping; and a finished session whose slot was reused is replayed from
`session_events`, so anything the human typed but never flushed to the CLI's transcript is
not in the replay.

## 6. Verification

`bash scripts/verify-embedded-terminal.sh` runs all three suites hermetically (no network,
no real CLI, never the user's tmux server):

1. **Runtime** `runtime/crates/stackspirit-core/tests/embedded_terminal_e2e.rs`: real tmux on a
   private `TMUX_TMPDIR` with a unique `-L stackspirit-e2e-<pid>-<n>` socket. Covers fixed slots
   `1..N`, in-place reuse with `clear-history` (no scrollback bleed), `N+1` overflow when
   all slots are held and its auto-close on process exit and on release, `takeover`
   resuming with `claude --resume <native_id>` / `opencode --session <id>`, and `release`
   ingesting new transcript turns exactly once across repeated cycles. Fake `claude` and
   `opencode` CLIs (built by the script) only record argv; a fake command runner serves
   `opencode export`. These tests skip with `SKIP` unless the fakes are first on `PATH`
   (a test cannot change its own environment), and the script fails on any `SKIP`.
2. **spirit-core** `crates/spirit-core/tests/terminal_pty.rs` (plus `terminal_view.rs`,
   `terminal_handoff.rs`): PTY `open`, `resize`, read-only `write` rejection, an
   interactive `write` round trip and `close`/`close_all` cleanup against a fake
   `stackspirit`.
3. **UI** `packages/spirit-ui/src/test/next/embeddedTerminalFlows.test.tsx` and
   `workerTerminalView.test.tsx`: full-height layout, Take over / Resume / Release flows,
   `Slot #N` and `Overflow #N` pills, and terminal-style replay (no event list), with
   `xterm.js` replaced by a recording fake and `MockBridge` as the host.

Not covered: a real Claude Code or opencode binary, a real SSH hop, and the owner's macOS
window. Those remain owner checks.
