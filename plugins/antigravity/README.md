# StackSpirit plugin for Antigravity

This bundle connects Antigravity to the local `stackspirit mcp` proxy. It adds the read-only
fleet cockpit (the `ui://stackspirit/fleet-status` MCP App, opened from the `StackSpirit`
pane or global entrypoint) and the `session_takeover` prompt.

Files:

- `plugin.json`: the manifest (name, server, UI entrypoints).
- `mcp_config.snippet.json`: the MCP server entry, with `<STACKSPIRIT_BIN>`, `<AGENT_SOCKET>`
  and `<SURFACE_ID>` placeholders.
- `icon.svg`, `icon.png`: the icon the manifest names (`"icon": "icon.svg"`).

## Install (decision)

The installer is `stackspirit plugin install antigravity`. It only writes this bundle into its
own directory (default `~/.stackspirit/plugins/antigravity`) and fills in the placeholders when
you pass `--surface`. **It never edits `~/.gemini/config/mcp_config.json`.** You merge the
printed `mcpServers.stackspirit` entry yourself, because that file also holds other servers
and Antigravity's file is not ours to rewrite.

```sh
stackspirit surface pair --session <SESSION> --kind antigravity --node <mac-name>
# --node names the Mac the surface runs on; run this on the home
stackspirit plugin install antigravity --surface <SURFACE_ID>
# merge mcp_config.snippet.json into ~/.gemini/config/mcp_config.json, restart Antigravity
```

`surface pair` refuses without `--node`. `--kind antigravity` requires a `stackspirit` binary
built from this repository or a release that contains it; an older installed binary does not
accept that kind.

`--dry-run` prints what would be written. An existing file that differs is kept unless you
pass `--force`. Nothing written holds a token or secret; the proxy reads the surface token
from the agent state.
