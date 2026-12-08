---
job: ss-279-async-takeover-capsule-no-self-loop-fix-1
status: done
branch: job/ss-279-async-takeover-capsule-no-self-loop
commits: ["8ab53589244ce876f87bc88ba33fa21316fd91ce"]
tests: "runtime: cargo fmt --check ok; clippy --workspace --all-targets -D warnings ok; stackspirit-core (agent, surface_lease) and stackspirit-agent all pass"
---

# ss-279 fix-1

The earlier report was `blocked` because `agent/dispatch.rs` (the background capsule build in `record_takeover`) is outside `owns`. The owner answered "resolved". The answer did not say how, and the fix-1 brief's `owns` list is unchanged, so I read it as accepting the `dispatch.rs` change. I kept the code as committed in 8ab53589 (no revert, no new edits) and re-ran the gates; all pass. If the owner meant "revert dispatch.rs", say so, because that would drop the async capsule on the orchestrator path.
