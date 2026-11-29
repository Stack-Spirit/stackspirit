---
job: ss-222-raw-terminal-pty-view
status: done
branch: job/ss-222-raw-terminal-pty-view
commits: [0312f74a]
tests: "cargo test -p spirit-core (all pass, incl. 6 new terminal_view); cargo check in apps/spirit-desktop/src-tauri ok; vitest packages/spirit-ui 74 files/664 tests pass; vitest apps/spirit-desktop 10 files/26 tests pass; tsc --noEmit clean in both"
---

# ss-222 raw terminal / PTY view

- **spirit-core** `terminal/`: `TerminalViewer::read` runs `tmux capture-pane -p -e -J -t =vowp-<id>: -S -N` (fallback: bare id) over the existing SSH remote. Argv-only, target validated, scrollback capped at 2000 lines, 512 KiB read cap, 256K-char tail returned. `sanitize_terminal` keeps only SGR colour sequences and `\n`/`\t`; strips OSC/DCS, cursor and private-mode sequences and control chars. Never sends keys, never reads files or env.
- **Tauri**: `session_terminal_read` in `commands/terminal.rs`, registered in `commands/mod.rs` and `lib.rs`.
- **Bridge**: `sessions.readTerminal` / `sessions.streamTerminal` on `SpiritBridge`, `TauriBridge`, `MockBridge`. Streaming is a polling subscription (1.5 s) that returns an unsubscribe function.
- **UI**: `WorkerTerminalView` is a #0D120F monospace `<pre>` that renders SGR as styled spans (no innerHTML), with a "Read-only stock CLI terminal" badge, live status, Pause/Resume and Copy output (plain text, escapes stripped). No input control exists.
- **Tests**: `crates/spirit-core/tests/terminal_view.rs`, `workerTerminalView.test.tsx`, and a new case in `commandContract.test.ts`.

## Notes / deviations
- The tmux session naming convention (`vowp-<session id>`, then bare id) is my assumption; I found no VOWP naming spec in the repo. Please confirm against the real VOWP tmux launcher. If a pane is not found the UI shows a typed `not_found` error.
- "Open session" still routes to the `workerSession` view. `WorkerSessionView.tsx` and `workerSession.test.tsx` are outside `owns`, so I kept that VOWP event timeline and Stop & Take over controls, and `NextShell.tsx` now renders the raw terminal pane directly under it. The stock CLI output itself is never put into bubbles. If the owner wants the timeline removed, that needs a follow-up job that owns those files.
- `ContextPanel.tsx` needed no change: its existing Open session button already reaches the new view.
- Ran `node scripts/fetch-engine.mjs` and `npm ci --ignore-scripts` locally (both outputs gitignored).
- Not run against a real server or tmux; all SSH is via `FakeCommandRunner`.
