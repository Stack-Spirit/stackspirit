---
job: ss-272-persist-activity-no-release-on-close-fix-1
status: done
branch: job/ss-272-persist-activity-no-release-on-close
commits: ["7c6dd94e"]
tests: "scripts/cargo-gate.sh test -p spirit-core passes in full (all binaries 0 failed); take_over_free_attach_validates_reports_and_releases passes 3/3 alone"
---

# ss-272 fix-1

Gate 3 failed with `AttachTimeout` in `take_over_free_attach_validates_reports_and_releases`. The test passes alone; the fake attach child is a spawned shell script, and under the parallel test load it exceeded the harness's 2s attach timeout. Raised the `writer_for` harness timeout in `crates/spirit-core/tests/chat_writer.rs` to 10s. The production `ATTACH_TIMEOUT` (15s) and the dedicated timeout test (150ms) are unchanged.
