---
job: ss-220-live-planned-executor-and-context-panel-wrap-fix-1
status: blocked
branch: job/ss-220-live-planned-executor-and-context-panel-wrap
commits: []
tests: "not re-run; no code changed"
---

## Fixed
- Removed the parent job's report from `.vowp/jobs/ss-220-live-planned-executor-and-context-panel-wrap/report.md`. It is outside this job's owns; the report now lives only at this job's path.

## Not fixed (needs owner decision)
- `runtime/crates/vowp-core/src/capacity/reload.rs` and `runtime/crates/vowp-core/src/fleet/cards.rs` are outside owns. The owns globs (`src/supervisor/**`, `src/snapshot/**`) match no files in this repo; `src/supervisor` and `src/snapshot` do not exist (only `src/loops/supervisor.rs`).
- The live `planned_executor` fix can only be made in those two files (the snapshot cards read config there). Reverting them would remove the feature and its test (`tests/fleet_snapshot.rs`), so I left them and did not edit the brief's owns.
- Needed: add `runtime/crates/vowp-core/src/capacity/reload.rs` and `runtime/crates/vowp-core/src/fleet/cards.rs` to owns, or explicitly accept the deviation. Until then owns_respected will still flag these two files.
