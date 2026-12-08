# StackSpirit MCP App and the Antigravity plugin

The fleet cockpit is one self-contained HTML MCP App, `ui://stackspirit/fleet-status`, served
by `stackspirit mcp` (see [MCP.md](MCP.md) for the tool, resource and `structuredContent`
contract). It is read-only: it polls the app-only `fleet_ui_state` tool and performs no writes. Its
only control is a local presentation toggle between the Fleet view and a Worker Graph view; the
toggle changes what is drawn and sends nothing. The gauges show CPU and Disk as percentages
with capacity details, and the Worker Graph is a read-only rendering of the same data. No
token, path, host name or endpoint is rendered.

## Antigravity plugin and installer decision

- **Plugin**: `plugins/antigravity/` holds a manifest and an MCP config template. The server
  is the existing local proxy; there is no second server and no extra protocol.
- **Installer**: `stackspirit plugin install antigravity [--surface <id>] [--agent-socket <path>]
  [--session <id>] [--dir <dir>] [--dry-run] [--force]`. It writes the bundle into its own
  directory and prints the config file to merge. It runs locally with no home database.
- **Decision: never auto-edit Antigravity's `mcp_config.json`.** The user merges the entry.
  Reason: the file is shared with other servers and owned by the client, a bad merge breaks
  every server, and a paste is easy to review. Revisit when Antigravity documents a plugin
  directory or a `mcp add` command.
- **Decision: the bundle is embedded in the binary** (and mirrored in `plugins/antigravity/`,
  with a test that the two match), so the installer works from a release binary with no
  checkout.
