---
job: ss-266-publish-takeover-to-home
status: done
branch: job/ss-266-publish-takeover-to-home
commits: ["94459344"]
tests: "fetch-engine, root fmt, root clippy -D warnings and cargo test -p spirit-core pass; runtime fmt, clippy -D warnings and cargo test --workspace --no-fail-fast pass (220 test binaries ok, exit 0)."
---

# ss-266: Take over is published to the home lease

## Cause
The co-located attach (`stackspirit agent orchestrator attach`) only wrote a node-local lease; the home's `leases` row never moved, so `orchestrator endpoint` kept the old owner.

## Changes (runtime/crates)
- protocol: new frames `OwnerPublish`, `OwnerHeartbeat`, `OwnerRelease` (agent→home) and `OwnerState` (home→agent) with `OwnerStatus {held, released, conflict, lost}`. No token or secret field.
- agent `socket.rs`: matching local socket requests/response and `owner_over_socket`; `client.rs` forwards them over the existing home connection and parks the reply until `OwnerState`.
- agent `attach.rs`: attach now records kind `desktop` (holder `stackspirit`) with label `StackSpirit Desktop · <node>`, publishes before writing the local lease (a live home owner without takeover refuses with `lease_conflict` and writes nothing), uses the home epoch in the grant, publishes on the existing 5 s heartbeat (re-publishes with takeover if the home lost the row), and releases on release/EOF/SIGTERM. With no running agent or an offline home the attach stays node-local as before.
- core `gateway.rs`: handles the frames. Publish upserts a `desktop` surface, reuses `acquire_fenced` (new epoch, job-owner fencing, takeover note), keeps the plaintext home lease token in connection memory only. Heartbeat uses the agent's beat (no home loop). Release clears the row and restores the previous surface's row if its heartbeat is still fresh.
- cli `mcp/proxy.rs`: exhaustive match arm only.

## Tests (hermetic)
- core/tests/agent.rs: `owner_publish_takes_the_home_lease_as_a_desktop_surface` (kind desktop, label, new epoch, heartbeat, no token), `owner_publish_without_takeover_is_a_conflict_and_changes_nothing`, `owner_release_clears_the_desktop_and_restores_the_previous_surface`.
- agent/tests/orchestrator.rs: `agent_attach_publishes_a_desktop_owner_and_clears_it_on_release` (frames carry no token/password), `agent_attach_refuses_when_the_home_has_a_live_owner_and_no_takeover`; existing grant test now expects `desktop`.
- protocol/tests/agent.rs: owner frames round-trip without a token.

## Fixture `orchestrator endpoint` while the agent holds
```json
{"name":"main","location":"node","node":"macbook","state":"running","access":"owner",
 "owner":{"surface_id":"<ulid>","kind":"desktop","label":"StackSpirit Desktop · macbook",
          "holder":"stackspirit","node":"macbook","mode":"interactive","state":"active","epoch":2}}
```
(Shape from the core test assertions on `session_owner`, which `endpoint`/`fleet status`/MCP `session_context` read; abridged.)

## Notes / limits
- The restored previous owner has no known plaintext token, so it only stays live on its original heartbeat (≤60 s) unless that surface re-acquires.
- Published owners are not released when the agent connection drops; they go stale after 60 s.
- `cached_read_answers_a_tool_timeout` (agent/tests/socket.rs) failed once under full-workspace load and passes alone 3/3; it is timing-based and unrelated to this change.
- I did not run the real desktop app end to end.
