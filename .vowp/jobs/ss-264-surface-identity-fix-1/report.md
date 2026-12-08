---
job: ss-264-surface-identity-fix-1
status: done
branch: job/ss-264-surface-identity
commits: ["f8a7c4b5"]
tests: "scripts/cargo-gate.sh test -p spirit-core passes (chat_endpoint 29/29)"
---

# ss-264 fix 1

## Problem
`an_error_turn_ends_the_working_state_and_never_leaks_raw_provider_text` failed intermittently. `fail_session` publishes the error event before the Session view that carries the cleared state, and the test stopped reading at the error event, so under load its last Session was still Streaming.

## Fix
Test only (`crates/spirit-core/tests/chat_endpoint.rs`): after the error event, keep reading until a non-Streaming Session view arrives (8s deadline). No production change.

## Notes
One full run also hit `chat_writer::attach_timeout_is_typed_and_leaves_no_child` (timing-sensitive, unrelated, untouched by this job); it passed on rerun.
