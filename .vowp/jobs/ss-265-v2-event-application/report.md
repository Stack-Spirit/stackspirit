---
job: ss-265-v2-event-application
status: done
branch: job/ss-265-v2-event-application
commits: ["c5756c62"]
tests: "fmt, clippy -D warnings and cargo test -p spirit-core pass (187 lib tests + all integration suites). UI typecheck/test not run: no node_modules in this worktree (tsc not found); no UI files changed."
---

# ss-265: v2 SSE events applied live

## Cause
`parse_engine_event` read only `properties` and v1 type names. The v2 envelope `{id, created, type, location, data}` therefore produced `Unknown` for everything, so no ChatEvents were emitted.

## Changes (crates/spirit-core)
- `sse.rs`: payload is `properties` (v1) or `data` (v2). New `parse_v2_event` maps `session.step.started`/`reasoning.started` to an assistant message, `text.delta`/`text.ended` to part updates (`text-<ordinal>`), `tool.*` to tool activity, `retry.scheduled` to retry status, `execution.started` to busy, `execution.succeeded/interrupted` to `ExecutionEnded`, `step.failed`/`execution.failed` to `TurnFailed` (typed kind, status), `session.model.selected` to `ModelSelected`. v1 mapping untouched.
- `pump.rs`: mapper emits `Mapped::Busy`, `TurnFailed` (assistant message carrying `error.kind`, the ss-261 card, without failing the session) and `ModelSelected`; `session.idle` plus `execution.succeeded` end the turn once (`settled` flag). Busy no longer maps to `RetryCleared` (existing test updated).
- `local.rs`: handlers for the new actions (busy sets Streaming, model selected updates the seat view, failure emits card). `sync_status` uses `/session/active` on v2 (`/session/status` returned 400) and derives busy from it.
- UI: `applyChatEvent` keys by the `ChatSessionId` the core routes by (not the native id), so no matching fix was needed; no UI change.

## Tests (crates/spirit-core/tests/chat_endpoint.rs, sse.rs)
- `v2_events_stream_a_reply_live_and_update_the_seat_without_a_reload`
- `a_v2_provider_quota_failure_renders_the_typed_error_card`
- `v2_envelope_reads_connected_and_unrouted_events`, `v2_text_events_map_to_part_updates`, `v2_failure_model_and_execution_events_are_typed`
- v1 stream still covered by `the_pump_attaches_to_event_on_a_v1_host` and the existing sse/pump tests.

## Diagnostic line
Not captured: no live app run in this worktree. The owner's line `op=event method=GET path=/api/event status=200 stream=true prefix=true` is unchanged by this fix.

## Caveats
- Reasoning text is not rendered (no transcript representation); reasoning.started only ensures the assistant message exists.
- Tool rows still come from the log reload on tool events, as in v1.
- Not verified against a real 2.x host.
