---
job: ss-263-catalog-and-capability-fresh-fix-1
status: done
branch: job/ss-263-catalog-and-capability-fresh
commits: ["56adb217"]
tests: "cargo-gate test -p spirit-core pass (all suites); clippy --workspace --all-targets -D warnings pass; fmt pass; chat_writer and chat_writer_lifecycle x30 under 8 busy-loop CPU hogs: 0 failures"
---

# ss-263 fix-1 report

## Problem
`a_live_connected_agent_slot_turns_takeover_on_and_off_without_rebuilding` got `NotHome` instead of `NodeHosted`.

## Cause
A test-only race, not the catalog change (that commit touched only `local.rs` and tests). `FakeVowp::new` copied the fake `vowp` script into a temp dir and then executed it. When a sibling test forked while the copy's write handle was open, the exec failed with ETXTBSY. `probe_endpoint` maps spawn failure to `NotHome`. I reproduced it under CPU load, and it also hit other tests in the file.

## Fix
`FakeVowp::new` in `tests/chat_writer.rs` and `tests/chat_writer_lifecycle.rs` now symlinks the already-executable fixture instead of copying it, so nothing is written before exec. I removed the now-unused `PermissionsExt` import. No production code changed.
