# StackSpirit for OpenCode

Connects OpenCode to the local `stackspirit mcp` proxy: the read-only fleet cockpit (MCP App `ui://stackspirit/fleet-status`, tool `fleet_dashboard`) and the `session_takeover` prompt.

Files:

- `icon.svg`, `icon.png`: the StackSpirit Meadow mark.
- `opencode.json` (MCP snippet; merge its `mcp.stackspirit` entry into your `opencode.json`).

Placeholders: `<STACKSPIRIT_BIN>` (path to the `stackspirit` binary), `<AGENT_SOCKET>` (agent socket) and `<SURFACE_ID>` (from `stackspirit surface pair`). No token or secret is stored here; the proxy reads the surface token from the agent state.

## Install

```sh
stackspirit surface pair --session <SESSION> --kind opencode --node <node-name>
# merge opencode.json's mcp.stackspirit entry, then restart OpenCode
```

Merge the entry into your existing config yourself; do not overwrite other servers.
