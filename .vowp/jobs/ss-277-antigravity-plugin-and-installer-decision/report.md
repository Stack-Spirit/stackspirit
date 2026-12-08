---
job: ss-277-antigravity-plugin-and-installer-decision
status: done
branch: job/ss-277-antigravity-plugin-and-installer-decision
commits:
  - f2441a6c
tests: "cargo test --lib in runtime: 155 passed, 0 failed (includes 4 new plugin tests); cargo clippy --lib --bins and cargo fmt --check clean. The brief lists no gates."
---

## What changed
- `plugins/antigravity/`: `plugin.json`, `mcp_config.snippet.json` (placeholders) and `README.md`.
- `stackspirit plugin list` and `stackspirit plugin install antigravity [--surface] [--agent-socket] [--session] [--dir] [--dry-run] [--force]` in `cmd/plugin.rs`, `cli.rs`, `cmd/mod.rs` and `lib.rs`. It runs locally before the `--node` redirect and needs no home database.
- Docs: new `docs/MCP-APP-UI.md` with the decision record, plus pointers in `docs/MCP.md` and `README.md`.

## Decisions
- The installer never edits `~/.gemini/config/mcp_config.json`. It writes only its own directory (default `~/.stackspirit/plugins/antigravity`) and prints the entry to merge.
- Files that already exist and differ are kept unless `--force` is passed. In that case the command exits 1.
- The bundle is embedded in the binary, because the crate's `include` list excludes `plugins/`. A test checks the embedded copy matches `plugins/antigravity/`.

## Notes
- `tests/plugin.rs` is compiled as a lib unit-test module (`include!` from `cmd/plugin.rs`, as `mcp` does). The root `Cargo.toml` is outside `owns`, so no `[[test]]` entry was added.
- The brief was thin on scope, so I read "plugin and installer decision" as the above. Say if the owner wanted something different.

## questions_for_owner
None.
