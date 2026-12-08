---
job: ss-262-v2-sse-stream
status: done
branch: job/ss-262-v2-sse-stream
commits: ["668ab6a4"]
tests: "fetch-engine ok; cargo fmt --check ok; clippy --workspace --all-targets -D warnings ok; cargo test -p spirit-core all pass (4 new chat_endpoint tests); UI typecheck/test NOT run (no node_modules in worktree)"
---

# ss-262: SSE pump on the v2 route

## What changed
- `local.rs` `read_sse`: tries the endpoint's detected prefix first (`/api/event` on 2.x, `/event` on 1.x). If the answer is HTML or a non-SSE type it retries once with the other prefix. If that retry also fails it reports "unsupported" (stays Ready, no reconnect loop, so the existing `non_sse_event_endpoint_stays_ready` test still holds).
- `diag.rs`: new `op=event` line (path, status, stream, prefix) via `record_event`, under `STACKSPIRIT_CHAT_DIAG`.
- Tests (`chat_endpoint.rs`): v2 pump attaches to `/api/event` and a delta reaches the bus; v1 attaches to `/event`; HTML on `/event` then retry on `/api/event`; error turn ends the working state and does not leak raw provider text.

## Diagnostic line for a streamed v2 turn
`chat_request op=event method=GET path=/api/event status=200 stream=true prefix=true`

## Findings and limits
- `request_head` already applied `/api` when `endpoint.api_prefix` was set, so the brief's "hard-coded /event" was only partly right. The pump's endpoint could still carry the wrong prefix and nothing verified the stream; both are now handled by verify plus retry.
- **Not verified against the live app server.** The fake v2 server emits v1-shaped frames (`message.updated`, `message.part.updated`, `session.idle`). The real `/api/event` frame shapes are not pinned in the parser (`sse.rs` knows only the v1 types), so tool call/result streaming and v2 `finish: "error"` mapping from live frames are unconfirmed. Next step: capture real `/api/event` frames and extend `parse_engine_event`.
- The error-turn test checks that the working state ends and an error event is published; the typed `provider.quota` card is covered by the existing ss-261 log-read test, not by live frames.
- No UI change was needed: the UI already consumes ChatEvents. `npm run typecheck/test -w @stackspirit/ui` was not run (no `node_modules`, no network install attempted).
- Local-chat latency: the bundled engine uses `api_prefix=false` and the same pump, so this fix does not change its path. I did not measure engine start, model catalog or first-token timings, so the actual latency source is unreported.
