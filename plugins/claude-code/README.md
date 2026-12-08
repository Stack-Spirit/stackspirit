# StackSpirit for Claude Code

Connects Claude Code to the local `stackspirit mcp` proxy: the read-only fleet cockpit (MCP App `ui://stackspirit/fleet-status`, tool `fleet_dashboard`) and the `session_takeover` prompt.

Files:

- `icon.svg`, `icon.png`: the StackSpirit Meadow mark.
- `hooks/hooks.json`: a `UserPromptSubmit` hook that injects a fixed, secret-free reminder to log each exchange with one turn-pair `session_append` call (`user_text` + `assistant_text`), so logging does not rely on the model remembering the protocol. The hook only adds context; it never reads or sends your prompt anywhere.
- `.claude-plugin/plugin.json`, `.mcp.json` (MCP entry) and `commands/session-takeover.md` (the `/session-takeover` command).

Placeholders: `<STACKSPIRIT_BIN>` (path to the `stackspirit` binary), `<AGENT_SOCKET>` (agent socket) and `<SURFACE_ID>` (from `stackspirit surface pair`). No token or secret is stored here; the proxy reads the surface token from the agent state.

## Install

```sh
stackspirit surface pair --session <SESSION> --kind claude-code --node <node-name>
# copy this directory as a plugin (e.g. claude --plugin-dir plugins/claude-code), or merge .mcp.json into your project .mcp.json
```

Merge the entry into your existing config yourself; do not overwrite other servers.
