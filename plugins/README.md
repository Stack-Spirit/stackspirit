# StackSpirit harness plugins

Each bundle points a harness at the local `stackspirit mcp` proxy and carries the StackSpirit icon, the MCP server config, the fleet cockpit MCP App entry and the `session_takeover` prompt.

| Harness | Directory | MCP config |
| --- | --- | --- |
| Antigravity | `antigravity/` | `mcp_config.snippet.json` |
| Claude Code | `claude-code/` | `.mcp.json` (+ `/session-takeover` command) |
| Codex | `codex/` | `mcp_config.snippet.toml` |
| OpenCode | `opencode/` | `opencode.json` |
| Cursor | `cursor/` | `mcp.json` |

Shared icon sources live in `assets/` (`icon.svg`, `icon.png`); each bundle carries a copy.

## Install

1. Pair a surface: `stackspirit surface pair --session <SESSION> --kind <harness> --node <node-name>`.
2. Fill the placeholders `<STACKSPIRIT_BIN>`, `<AGENT_SOCKET>`, `<SURFACE_ID>` in the harness snippet. Every snippet launches `stackspirit mcp --agent-socket <AGENT_SOCKET> --surface <SURFACE_ID>`.
3. Merge the entry into the harness config and restart it. Never overwrite the harness's existing servers.

`stackspirit plugin install antigravity --surface <SURFACE_ID>` automates this for Antigravity only; the other harnesses are installed by merging the snippet by hand. See each directory's `README.md`.

Claude Code also ships `hooks/hooks.json`, which reminds the model on every prompt to log the exchange with one turn-pair `session_append`. The other harnesses have no bundled hook yet; they rely on `initialize.instructions`.
