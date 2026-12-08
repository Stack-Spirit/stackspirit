# StackSpirit for Codex

Connects Codex to the local `stackspirit mcp` proxy: the read-only fleet cockpit (MCP App `ui://stackspirit/fleet-status`, tool `fleet_dashboard`) and the `session_takeover` prompt.

Files:

- `icon.svg`, `icon.png`: the StackSpirit Meadow mark.
- `plugin.json` and `mcp_config.snippet.toml` (merge into `~/.codex/config.toml`).

Placeholders: `<STACKSPIRIT_BIN>` (path to the `stackspirit` binary), `<AGENT_SOCKET>` (agent socket) and `<SURFACE_ID>` (from `stackspirit surface pair`). No token or secret is stored here; the proxy reads the surface token from the agent state.

## Install

```sh
stackspirit surface pair --session <SESSION> --kind codex --node <node-name>
# merge mcp_config.snippet.toml into ~/.codex/config.toml, then restart Codex
```

Merge the entry into your existing config yourself; do not overwrite other servers.
