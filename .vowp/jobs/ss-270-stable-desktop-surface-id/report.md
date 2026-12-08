---
job: ss-270-stable-desktop-surface-id
status: done
branch: job/ss-270-stable-desktop-surface-id
commits: ["6a38d044"]
tests: "fetch-engine ok; cargo fmt --check ok; clippy --workspace --all-targets -D warnings ok; cargo test -p spirit-core ok (byok_live_sidecar failed once under full-suite load, passed 2/2 on two isolated reruns); npm run test -w @stackspirit/ui NOT run: vitest not installed in this worktree (exit 127), no UI files changed"
---

# ss-270 report

## Changes
- New `engine/chat/surface.rs` (`SurfaceIdentity`): one ULID per install, persisted at `~/.stackspirit/surface.json` (0600, atomic write), loaded once, reused for every attach/takeover/restart. `ChatWriterConfig::with_surface_dir` overrides the dir (tests).
- `writer.rs`: `spawn_attach` uses the persisted id instead of a fresh ULID. `probe` adopts a live co-located home owner whose surface id is ours (re-attach with the same surface, `--takeover` only if the agent reports a conflict on our own surface) so the view is Held/writable with no Take over. A desktop owner with a different id is labelled "... (other window)" (probe, watch, and session open in `local.rs`). `observed_ownership` is now `pub`.
- Fixture `fake-vowp`: new `home-owner=desktop-surface` mode.

## Tests (crates/spirit-core/tests/chat_writer.rs)
- two_takeovers_from_the_same_app_use_the_same_surface_id
- a_home_owner_that_is_this_install_is_adopted_as_owner_without_takeover
- a_different_desktop_surface_stays_read_only_and_is_named_other_window
- the_persisted_surface_file_is_private_stable_and_holds_no_secret

## Persisted file shape
`{"surface_id":"<26-char ULID>"}` (mode 0600, no token)

## Notes
- Default location is `~/.stackspirit/surface.json` because `state.rs` (not owned) builds `ChatWriterConfig::new()`; the desktop can later pass its app data dir via `with_surface_dir`.
- "Second takeover does not create a row" is asserted via identical surface ids passed to the agent; the fake has no home row store.
