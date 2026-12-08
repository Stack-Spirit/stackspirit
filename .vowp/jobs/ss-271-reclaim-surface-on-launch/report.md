---
job: ss-271-reclaim-surface-on-launch
status: done
branch: job/ss-271-reclaim-surface-on-launch
commits: ["c769bf0a"]
tests: "fetch-engine ok; cargo fmt --check ok; clippy --workspace --all-targets -D warnings ok; cargo test -p spirit-core all pass (chat_writer 44); runtime stackspirit-store surface_prune pass; ui typecheck ok, ui tests 710 pass"
---

# ss-271: keep the desktop surface across restarts

## What changed
- **Identity file** (`surface.rs`): `~/.stackspirit/surface.json`, mode 0600, no token:
  `{ "surface_id": "<ulid>", "last_held": "<rfc3339>" }` (`last_held` omitted when not held).
  `mark_held()` on a successful takeover, `clear_held()` on explicit Release.
- **Exit vs Release** (`writer.rs`, `local.rs`, `state.rs`): the Tauri exit hook now calls
  `release_writer_on_exit`, which releases the lease but keeps the marker. Only
  `release_writer`/`ChatWriter::release` clear it.
- **Reclaim on launch** (`writer.rs`): the first probe of a process (chat attach/open) re-attaches
  with the persisted id and `takeover = true` when `last_held` is set and the home owner is none or
  a row for this same surface. Another surface's row (live or stale) is left alone: read-only + Take
  over as before. A lease lost while running is never silently retaken (first probe only).
- **UI state**: the writer view reports `attaching` with new reason `restoring` from construction
  until the first probe ends; `ChatView.tsx` shows "Restoring your session…". A failed reclaim falls
  back to the normal Available (read-only + Take over).
- **Prune** (runtime): `Store::prune_unreferenced_desktop_surface` deletes a `desktop` surface only
  if no lease and no `surface_tokens` (paired) row references it, in one DELETE. Called from
  `release_agent_lease` after a successful release.

## Tests (names)
- `chat_writer.rs`: `reclaim_takeover_quit_relaunch_is_writable_on_the_same_surface_without_a_click`,
  `reclaim_explicit_release_then_relaunch_does_not_reclaim`,
  `reclaim_stays_read_only_when_another_live_surface_owns_the_session`,
  `reclaim_identity_file_is_private_and_holds_no_token`
- `runtime/.../tests/surface_prune.rs`: `releasing_deletes_an_unreferenced_desktop_row_and_keeps_referenced_ones`
- Fixed `writer_view_never_carries_a_token_or_transport_value` to use a private identity dir (it read
  the machine's real surface.json, which now can carry a held marker).

## Identity file shape
```json
{"surface_id":"01J...ULID","last_held":"2026-12-01T10:00:00Z"}
```

## Follow-ups outside `owns`
- `packages/spirit-ui/src/bridge/wire.ts`: add `"restoring"` to `ChatWriterReason`. ChatView
  compares the reason as a string until then.
- `runtime/crates/stackspirit-core/src/agent/gateway.rs` `release_owner` (owner_release on the agent
  socket, which is how the desktop releases) does not yet call the prune; only
  `release_agent_lease` does. Add `store.prune_unreferenced_desktop_surface(surface)` after a
  successful release there. The three existing stale `desktop` rows are not removed retroactively.
- `session_terminals` has no surface column, so it is not part of the prune predicate.
- No new vitest for the "Restoring" copy was added.
- `npm ci --offline` was needed in the fresh worktree before the UI gates could run.
