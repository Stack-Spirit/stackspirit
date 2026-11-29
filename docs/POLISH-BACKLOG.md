# Desktop & Runtime Polish Backlog (Owner QA Notes — 2026-11-29)

> Saved from Phase 1 owner testing. Queue after `ss-217`–`ss-219` (Universal Session surface switching) finish.

## 1. Stale `planned_executor` on queued/pending jobs
- **Observed:** Pending worker job `ss-218` displayed `Planned provider: DeepSeek / OpenCode / DeepSeek V4.1 Flash` even after `[profiles.worker]` was updated to `claude-code:claude-sonnet-5-5@medium` (and active workers dispatched on Claude).
- **Fix:** Ensure the supervisor's snapshot / `planned_executor` resolver reloads `[profiles.*]` from `stackspirit.toml` / `config.toml` (or watches mtime) instead of serving a startup-cached ladder, so pending jobs always show the exact provider/harness/model they will actually run on.

## 2. Right Context Panel horizontal overflow / clipping
- **Observed:** Long values in the right-hand job inspector (`ContextPanel.tsx`, e.g. `DeepSeek V4.1 Flas...`) overflow or clip at the edge of the panel instead of wrapping cleanly.
- **Fix:** Audit `.nx-panel`, `.nx-kv`, and `dd` values for `min-width: 0`, `overflow-wrap: anywhere`, and responsive grid tracks so no text ever clips or forces horizontal scroll in the right rail.

## 3. Desktop app startup white flash
- **Observed:** Launching `StackSpirit.app` shows a bright white blank window before the UI loads and fits into the frame.
- **Fix:** Start the Tauri main window hidden (`"visible": false` in `tauri.conf.json`) with a theme-matched native background color (`#F5F7F0` light / `#0D120F` dark) and call `getCurrentWindow().show()` after the first styled frame mounts (matching the OpenCode / DeepSeek harness desktop startup pattern).

## 4. Minimum window size too restrictive
- **Observed:** `StackSpirit.app` cannot be resized smaller than its current minimum dimensions, making side-by-side desktop use harder.
- **Fix:** Lower `minWidth` / `minHeight` in `apps/spirit-desktop/src-tauri/tauri.conf.json` (e.g. `640×480` or `520×440`) and verify the sidebar auto-collapses smoothly at narrow widths so the app feels crisp even as a compact side-panel window.

## 5. Cleaner loading state
- **Observed:** Initial connection/hydration loading feels abrupt and cluttered.
- **Fix:** Use a calm, minimal Meadow loading shell (inspired by OpenCode / DeepSeek harness) with smooth transition into the live cockpit once the first snapshot arrives.

## 6. "Open session" opens a true raw terminal / PTY view (ToS-clean for stock CLIs)
- **Requirement:** Clicking **Open session** on a worker or stock-CLI session (such as Claude Code, Gemini CLI, or Antigravity) must open a real terminal/PTY view rendering the exact live terminal/tmux output from the Always-On Machine inside a contained terminal pane — never wrapping or re-formatting stock consumer-subscription CLIs into custom chat bubbles.

