---
job: antigravity-readme-pair-node
status: done
branch: job/antigravity-readme-pair-node
commits:
  - 517f3b7a
tests: "git diff --check clean; vowp surface pair --help shows --node; grep shows corrected flags; node scripts/check-doc-links.mjs NOT RUN (node not installed in this worktree environment); scripts/check-public-readiness.sh fails on pre-existing scripts/vps-desktop.sh:8 (ipv4), outside owns, not touched by this job"
---

# Report

- plugins/antigravity/README.md: pair example now includes `--node <mac-name>` with a comment saying it names the Mac the surface runs on. Added a sentence that `--kind antigravity` needs a binary built from this repo or a release containing it.
- Checked every command in the README and docs/MCP-APP-UI.md against cli.rs/surface.rs/plugin.rs: `plugin install antigravity` flags (--surface, --agent-socket, --session, --dir, --dry-run, --force) all exist; `surface pair` flags (--session, --kind, --node required, --app, --replace, --label) match. No example claims the installer edits mcp_config.json. docs/MCP-APP-UI.md needed no change.
- Docs only; no code, Cargo, or test changes.

## Gate caveats
- check-doc-links.mjs could not run (no `node`). The only link change is none; no links were added.
- check-public-readiness.sh blocks on scripts/vps-desktop.sh:8, which this job does not own. Needs the owner.
