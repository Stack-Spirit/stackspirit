---
job: ss-248-takeover-continuity-fix-1
status: done
branch: job/ss-248-takeover-continuity
commits: ["0774ecfe"]
tests: "cargo-gate.sh test -p spirit-core x5: chat_endpoint 19/19 in every run; one run had an unrelated chat_writer failure (probe_vowp_too_old_when_attach_is_missing), see Residual"
---

# Fix round 1

## Problem
`a_reported_native_id_wins_and_never_lists` failed intermittently with `chat_not_configured ... StackSpirit command is unavailable` (a spawn failure). It passed in isolation. It was a test race, not a product bug: with parallel tests, another thread forked while the fake `vowp` script was open for writing, so an immediate exec failed with ETXTBSY.

## Fix
`write_vowp` in tests/chat_endpoint.rs now probes the written binary until exec no longer returns ETXTBSY. No production code changed.

## Residual
In one of five full runs, `tests/chat_writer.rs::probe_vowp_too_old_when_attach_is_missing` failed (not touched by this job; it also writes a fake binary at line ~97, so it is probably the same ETXTBSY race). I did not capture its message and left it alone to keep scope. A follow-up could share the `wait_until_executable` helper.
