---
job: ss-220-live-planned-executor-and-context-panel-wrap
status: done
branch: job/ss-220-live-planned-executor-and-context-panel-wrap
commits: [edc69a7b]
tests: "cargo test -p vowp-core --no-fail-fast: all pass (incl. new planned_executor_follows_profile_edits_without_a_restart); vitest src/test/next: 44 files / 372 tests pass (incl. new contextPanelWrap.test.tsx)"
---

## Item 1: live planned_executor
- Snapshot cards read `deps.config_now()`, which only changes when the supervisor's reload tick runs (a snapshot-only process never ticks), so pending jobs showed the startup ladder.
- Added `capacity::reload::live_config`: compares the on-disk fingerprint (mtime + sha256 of project `vowp.toml` and node `config.toml`) with the applied one and parses the disk config when they differ. Read-only: it swaps nothing and writes no ledger rows. An invalid or missing file keeps the effective config.
- `fleet/cards.rs` uses it for the queue's `planned_executor`.
- Test: `tests/fleet_snapshot.rs::planned_executor_follows_profile_edits_without_a_restart` edits `[profiles.worker]` between two snapshots on the same `Deps`.

## Item 2: Context panel wrapping
- theme.css: `min-width: 0` / `overflow-wrap: anywhere` on `.nx-drawer__body`, `.nx-panel__section`, `.nx-kv` (tracks now `minmax(0,max-content) minmax(0,1fr)`), `dt`, `dd`, job title; the job id in the job head wraps instead of ellipsising. ContextPanel.tsx needed no change.
- Test: `contextPanelWrap.test.tsx` renders the real panel and asserts the stylesheet contract (jsdom has no layout).

## Notes for owner
- **owns deviation:** `runtime/.../src/supervisor/**` and `src/snapshot/**` do not exist in this repo; the real code is `src/fleet/cards.rs` and `src/capacity/reload.rs`, which I edited (small, additive). Please confirm that is acceptable for the owns_respected gate.
- One unrelated, time-based CLI test (`capacity_history_clamps_since...`) failed once in the first full run and passed on rerun; not related to this change.
- Ran `npm ci` in the worktree to run vitest (no tracked files changed).
