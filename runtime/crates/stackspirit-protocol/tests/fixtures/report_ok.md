---
job: sample-job
status: done
branch: job/sample-job
commits: [abc1234, def5678]
tests:
  command: cargo test -p stackspirit-graph
  passed: 31
  failed: 0
files_changed:
  - crates/stackspirit-graph/src/lib.rs
open_items: []
questions_for_owner: []
---

# sample-job — report

`stackspirit-graph` is implemented and green.

## What was built

The DAG and the state machine.
