---
job: ss-213-orchestrator-resume-rehome-fix-1
status: done
branch: job/ss-213-orchestrator-resume-rehome
commits: [93fc9eb]
tests: "scripts/cargo-gate.sh test -p spirit-core --locked: 165 unit tests and every integration suite pass, incl. 43 local_orchestrator tests with the 3 d6_resume_* cases; scripts/cargo-gate.sh fmt --all -- --check: clean; scripts/cargo-gate.sh clippy --workspace --all-targets -- -D warnings: clean"
---

## Finding 1 (owns_respected): resolved by widening owns

The owner widened the job's `owns` to include `crates/spirit-core/src/service.rs` (confirmed in the
supervisor job record), where `orchestrator_resume` lives. No code changed this round; the retry
re-runs the checks against the existing commit `93fc9eb`.

Every path changed on this branch is now inside the widened owns:

- `crates/spirit-core/src/engine/local.rs`
- `crates/spirit-core/src/service.rs`
- `crates/spirit-core/tests/local_orchestrator.rs`
- `docs/RELEASE-D6.md`
- `.vowp/jobs/ss-213-orchestrator-resume-rehome-fix-1/report.md` (job report, exempt as usual)

## Re-run commands

- `scripts/cargo-gate.sh test -p spirit-core --locked` — all pass. The 43 `local_orchestrator`
  tests include `d6_resume_rehomes_a_stopped_card_naming_a_stale_node`,
  `d6_resume_refuses_a_live_orchestrator_owned_by_another_node`, and
  `d6_resume_on_the_active_node_does_not_move`.
- `scripts/cargo-gate.sh fmt --all -- --check` — clean.
- `scripts/cargo-gate.sh clippy --workspace --all-targets -- -D warnings` — clean.

## What changed originally (commit 93fc9eb)

- `engine/local.rs`: `LocalOrchestratorGuard::active_node()` and
  `LocalOrchestratorState::drop_stale_node()`.
- `service.rs` (`orchestrator_resume`): a stopped card naming a stale node is dropped, the guard is
  re-checked against the active node, and the orchestrator is moved to the active node then resumed
  in one click. A live card owned by another node still refuses with `node_name` and points at the
  explicit `orchestrator_takeover`; a card on the active node resumes with no move.
- Tests and `docs/RELEASE-D6.md` distinguish stale stopped cards (eligible for re-home) from active
  other-node ownership (still refused).
