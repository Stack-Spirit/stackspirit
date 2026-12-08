# StackSpirit for Cursor

Connects Cursor to the local `stackspirit mcp` proxy: the read-only fleet cockpit (MCP App `ui://stackspirit/fleet-status`, tool `fleet_dashboard`) and the `session_takeover` prompt.

Files:

- `icon.svg`, `icon.png`: the StackSpirit Meadow mark.
- `mcp.json` (merge into `~/.cursor/mcp.json` or `.cursor/mcp.json`).

Placeholders: `<STACKSPIRIT_BIN>` (path to the `stackspirit` binary), `<AGENT_SOCKET>` (agent socket) and `<SURFACE_ID>` (from `stackspirit surface pair`). No token or secret is stored here; the proxy reads the surface token from the agent state.

## Install

```sh
stackspirit surface pair --session <SESSION> --kind cursor --node <node-name>
# merge mcp.json into ~/.cursor/mcp.json, then reload Cursor
```

Merge the entry into your existing config yourself; do not overwrite other servers.
