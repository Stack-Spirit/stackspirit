# Desktop & Runtime Polish Backlog (Owner QA Notes — 2026-11-29)

> Saved from Phase 1 owner testing. Queue after `ss-217`–`ss-219` (Universal Session surface switching) finish.

## 1. Stale `planned_executor` on queued/pending jobs
- **Status:** Shipped in `ss-220` (`3823085f` on `main`; pre-merge hash `edc69a7b`). The supervisor now reloads the effective config from the project `stackspirit.toml` and node `config.toml` on disk (`runtime/crates/stackspirit-core/src/capacity/reload.rs`) instead of serving a stale startup ladder. Test: `runtime/crates/stackspirit-core/tests/fleet_snapshot.rs`.
- **Observed:** Pending worker job `ss-218` displayed `Planned provider: DeepSeek / OpenCode / DeepSeek V4.1 Flash` even after `[profiles.worker]` was updated to `claude-code:claude-sonnet-5-5@medium` (and active workers dispatched on Claude).
- **Fix:** Ensure the supervisor's snapshot / `planned_executor` resolver reloads `[profiles.*]` from `stackspirit.toml` / `config.toml` (or watches mtime) instead of serving a startup-cached ladder, so pending jobs always show the exact provider/harness/model they will actually run on.

## 2. Right Context Panel horizontal overflow / clipping
- **Status:** Shipped in `ss-220` (`3823085f` on `main`; pre-merge hash `edc69a7b`). The context panel wraps long values. Test: `packages/spirit-ui/src/test/next/contextPanelWrap.test.tsx`.
- **Observed:** Long values in the right-hand job inspector (`ContextPanel.tsx`, e.g. `DeepSeek V4.1 Flas...`) overflow or clip at the edge of the panel instead of wrapping cleanly.
- **Fix:** Audit `.nx-panel`, `.nx-kv`, and `dd` values for `min-width: 0`, `overflow-wrap: anywhere`, and responsive grid tracks so no text ever clips or forces horizontal scroll in the right rail.

## 3. Desktop app startup white flash
- **Status:** Shipped in `ss-221` (`c3726381`). `tauri.conf.json` sets the `main` window `"visible": false` and `"backgroundColor": "#F5F7F0"` (light only; **no dark native background is set**). `main.tsx` calls the `show_main_window` command after the first two animation frames, with a 1500 ms frontend fallback; `lib.rs` adds a 4000 ms backend fallback so the window can never stay hidden.
- **Observed:** Launching `StackSpirit.app` shows a bright white blank window before the UI loads and fits into the frame.
- **Fix:** Start the Tauri main window hidden (`"visible": false` in `tauri.conf.json`) with a theme-matched native background color (`#F5F7F0` light / `#0D120F` dark) and call `getCurrentWindow().show()` after the first styled frame mounts (matching the OpenCode / DeepSeek harness desktop startup pattern).

## 4. Minimum window size too restrictive
- **Status:** Shipped in `ss-221` (`c3726381`). `minWidth`/`minHeight` are now `540`/`440` (default size `1440x900`). Sidebar auto-collapse at narrow widths was not separately recorded here.
- **Observed:** `StackSpirit.app` cannot be resized smaller than its current minimum dimensions, making side-by-side desktop use harder.
- **Fix:** Lower `minWidth` / `minHeight` in `apps/spirit-desktop/src-tauri/tauri.conf.json` (e.g. `640×480` or `520×440`) and verify the sidebar auto-collapses smoothly at narrow widths so the app feels crisp even as a compact side-panel window.

## 5. Cleaner loading state
- **Status:** Shipped in `ss-221` (`c3726381`). `NextShell.tsx` renders a calm `loading-shell` (`nx-welcome nx-boot`, `aria-busy`) until the first snapshot; test: `packages/spirit-ui/src/test/next/loadingShell.test.tsx`.
- **Observed:** Initial connection/hydration loading feels abrupt and cluttered.
- **Fix:** Use a calm, minimal Meadow loading shell (inspired by OpenCode / DeepSeek harness) with smooth transition into the live cockpit once the first snapshot arrives.

## 6. "Open session" opens a true raw terminal / PTY view (ToS-clean for stock CLIs)
- **Status:** Shipped as an embedded terminal (`ss-229`, `ss-230`, `ss-231`); not yet owner-verified. Architecture: [`EMBEDDED-TERMINAL-PLAN.md`](EMBEDDED-TERMINAL-PLAN.md); desktop decisions: [`HANDOFF-DESKTOP-UI.md`](HANDOFF-DESKTOP-UI.md) §4.
  - **What is real today:** Open session shows a full-height `xterm.js` pane (`packages/spirit-ui/src/next/WorkerTerminalView.tsx`) fed by a `portable-pty` that runs `stackspirit terminal attach <session> --readonly|--interactive`, locally or through `ssh -tt` (`crates/spirit-core/src/terminal/pty.rs`). The server keeps managed tmux slots `1..N` and auto-closing overflow windows `N+1…` for a human resume when every slot is busy. A live worker streams read-only; **Take over in terminal** cancels the turn and reopens the slot with the stock CLI at its native id, **Resume in terminal** does the same for a finished session, and **Release** frees the window. Release ingests the CLI's new transcript turns idempotently into `session_events` (ASIF). A finished session is replayed as terminal text in the same pane. Hermetic E2E: `bash scripts/verify-embedded-terminal.sh` (fakes only).
  - **Historical:** `ss-222` (`0312f74a`) was the first view, a read-only `tmux capture-pane` poll with no keyboard input. It was replaced by the embedded terminal above and is not current behavior.
- **Requirement:** Clicking **Open session** on a worker or stock-CLI session (such as Claude Code, Gemini CLI, or Antigravity) must open a real terminal/PTY view rendering the exact live terminal/tmux output from the Always-On Machine inside a contained terminal pane — never wrapping or re-formatting stock consumer-subscription CLIs into custom chat bubbles.


## Remaining (as of the merged Phase 1 polish)

- **Not owner-verified (item 6):** the macOS smoke of the embedded terminal against a live server is still unrun. The hermetic suites use fakes; no real Claude Code/opencode binary, SSH hop or macOS window has been exercised.
- **Terminal limits (item 6, from `EMBEDDED-TERMINAL-PLAN.md`):** Take over waits up to 2 s for the headless run to exit before respawning the slot. Sync is by transcript ingestion only (no screen scraping, nothing types into a pane), so anything typed in the terminal but never flushed to the CLI's transcript is not captured, including in the replay of a finished session whose slot was reused.
- **Not shipped (item 3):** a dark-theme native window background (`#0D120F`); only the light `#F5F7F0` is configured.
- **Not recorded (item 4):** a check that the sidebar collapses smoothly at the `540x440` minimum.
- **Owner-run, unrecorded:** the macOS UI smoke of items 1–6 has not been run by the owner or recorded. Automated tests (`fleet_snapshot.rs`, `contextPanelWrap.test.tsx`, `loadingShell.test.tsx`) are not owner evidence.
