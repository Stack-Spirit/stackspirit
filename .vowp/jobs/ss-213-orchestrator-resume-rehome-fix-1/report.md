---
job: ss-213-orchestrator-resume-rehome-fix-1
status: blocked
branch: job/ss-213-orchestrator-resume-rehome
commits: []
tests: "cargo test -p spirit-core --locked: 165 passed, 0 failed (no code changed this round)"
---

## Finding 1 (owns_respected): not fixed, needs a supervisor decision

`crates/spirit-core/src/service.rs` is outside the `owns` list, but only because of a typo in it.
`owns` lists `crates/spirit-core/src/engine/service.rs`, which does not exist. The brief itself says
the change belongs in "the service resume path (service.rs orchestrator_resume)" and says
"Widen owns accordingly".

I did not do either of the following:
- **Revert the `service.rs` change.** That is where `orchestrator_resume` lives, so the feature
  (one-click re-home of a stopped card, other-node refusal, explicit takeover) would be removed and
  the three `d6_resume_*` tests would fail.
- **Edit `owns` in the brief or move the logic elsewhere.** The `owns` list is the supervisor's
  gate input, and this round said not to widen scope.

Please either correct `owns` to `crates/spirit-core/src/service.rs` and re-run the gate, or tell me
to drop the `service.rs` change.
