# MCP server, fleet tools and dashboard

`stackspirit mcp` is StackSpirit's local stdio MCP server. It speaks newline-delimited
JSON-RPC 2.0 over stdin/stdout, so an MCP client starts it as a child process and no
network port is opened. The preserved `stackspirit` alias runs the same server and command tree.

The server has three modes: a read-only no-flag server, a full session server, and the
local agent proxy. All three serve the `ui://stackspirit/fleet-status` MCP Apps widget,
`fleet_dashboard` and the app-only `fleet_ui_state` with the same structured payload.

## What runs where

| Mode | Command | Runs on | What it serves |
|---|---|---|---|
| Read-only | `stackspirit mcp` | The machine with the local home, or a control machine for the saved Home | Eight read tools (the seven below and `session_context`) and the fleet-status resource; every write tool is refused with JSON-RPC `-32601` |
| Full session | `stackspirit mcp --session <id> --surface <id> --token-file <file>` | The Home, or a control machine routing to it | All 17 tools and the resource; session writes check the lease token |
| Local agent proxy | `stackspirit mcp --agent-socket <socket> --surface <id>` | An enrolled Mac or Linux agent node | `initialize`, `ping`, `tools/list`, `resources/list` and `resources/read` locally; `tools/call` is forwarded over the agent socket, except `fleet_dashboard` and `fleet_ui_state`, which are composed from four forwarded reads |

`stackspirit mcp` works in every row. The no-flag mode is what `npx -y stackspirit mcp` starts.

The full server requires `--session`, `--surface` and `--token-file` together.
`--agent-socket` selects the proxy, requires `--surface`, and conflicts with `--session`
and `--token-file`. A local orchestrator registers the proxy form in its configuration;
the proxy needs a paired surface, opens no store and reads no secret.

With no flags, `stackspirit mcp` is read-only. On a Home it reads the local state. On a
control machine it resolves the saved Home through the desktop host and reads through that
saved route; when the Home is unreachable it can serve the cached snapshot and reports the
cache's freshness. The snapshot is marked `stale` only when the fetch is older than three
supervisor ticks or its recorded heartbeat is stale, so a fresh cache still reports
`stale: false`. The client entry never names an SSH target.

## Connect a client

The minimal entry for any MCP client is:

```json
{
  "mcpServers": {
    "stackspirit": {
      "command": "stackspirit",
      "args": ["mcp"]
    }
  }
}
```

It contains no token, API key, password or SSH argument. The saved machine is resolved by
the CLI, not by an argument in the file. The desktop app's
Settings → **Connect to StackSpirit** panel shows this as one universal `mcpServers`
snippet that works in any MCP client. **Copy config** is copy-only: it does not run the
command, write a client config, start the server or open a tunnel. A **Local (stdio)** /
**Account OAuth** toggle switches the snippet to the hosted
`https://mcp.stackspirit.io/mcp` endpoint (`{ "url": ... }`) and leaves sign-in to each
client. **Ask Chat to set it up** hands a prompt to chat. The local entry remains
account-free and secret-free.

Settings has two separate views for your own tools, apart from Connect to StackSpirit:

- **Your CLIs** is one list of harness and developer CLIs, each row with a `Mac:` and a
  `Server:` pill (Signed in, Installed, Not installed, Not scanned, or Not connected when
  no Server is attached). It shows the last saved scan first through `loadCachedClis`
  (instant, never probes); **Rescan** calls `rescanClis` (falling back to `scanClis` per
  target on a bridge without it). **Set up / Fix in Chat** and **Add CLI** hand a prompt
  to chat.
- **Your MCPs** lists only harnesses connected to StackSpirit, each as an expandable
  accordion, for **This Mac** or the Server (`listHarnessMcps`). OpenCode and StackSpirit
  are always shown; the others come from the saved harness connections
  (`loadCachedHarnesses`) and are filtered by the selected machine. If that connection
  state is unavailable, harnesses with a config file on the machine are shown instead.
  Each row has a brand icon, the harness name, a `Mac` / `Server` / `Both` badge and an
  attached-MCP count. Expanding a row lists the MCPs attached to it with an icon,
  transport and command (or URL), an Attached toggle and **Detach**; both call
  `toggleHarnessMcp`, and are disabled for a harness with no config file. An attach
  picker with **Attach** adds any MCP not yet attached, and **Ask chat to add one** hands
  a prompt to chat. **Add MCP** and **Set up in Chat** also hand off prompts.

The bridge carries CLI names, versions and auth state plus MCP server names, transports,
commands/args, URLs and env/header key names; it never carries a secret value. Harness
connection state (`loadCachedHarnesses`, `probeHarnesses`, `disconnectHarness`) belongs
to Settings → **Harnesses**; see [`HARNESSES.md`](HARNESSES.md). These panels are
implemented in the desktop code but owner-run pending; none of the accordion behaviour
has been verified by the owner. The preview `MockBridge` is being
filled separately, so this page makes no preview-behaviour claims for the cached,
rescan or disconnect methods.

If the CLI is not installed globally, `npx -y stackspirit mcp` starts the same server. In
Settings, the **StackSpirit CLI** card shows `npm install -g stackspirit` with **Copy**,
and **Verify** calls `scanClis("local")` and reports Installed or Not detected.

## Tools

The full server lists 18 tools (the 16 original names plus the additive `session_context` and `session_append`); the read-only server lists the six read tools below plus `session_context`. A
`tools/call` result always has a `content` array with one `text` item and an `isError`
flag. `fleet_dashboard` puts Markdown in that item; the other tools put compact JSON
there. A tool failure is not a JSON-RPC error: it returns `isError: true` and text in the
form `<kind>: <message>` so the model sees the refusal. The local proxy adds `code` and
`retryable` members to a forwarded failure.

### Read tools

| Tool | Arguments | Returns |
|---|---|---|
| `fleet_status` | `project` (optional) | JSON `FleetStatus`: the snapshot, its source (`local`, `remote` or `cache`), `fetched_at` and `stale` |
| `fleet_dashboard` | `project` (optional) | One Markdown document with a Markdown heading, an ASCII gauge summary, a project table and any active brakes, plus `structuredContent` (see below) |
| `fleet_ui_state` | `project` (optional) | App-only (`_meta.ui.visibility: ["app"]`): the structured live payload below as `structuredContent`, with the same JSON as a text item |
| `fleet_queue` | `project`, `state` (optional) | JSON array of queued and waiting jobs with project, job id, title and state |
| `inbox_list` | `project`, `all` (optional) | JSON array of open questions and approvals; `all` also returns answered and dismissed items |
| `capacity_report` | none | JSON capacity report: target, brakes, host sample, estimates, waiting jobs and cluster totals |
| `session_tail` | `session`, `after_seq`, `limit` | JSON array of session events; `limit` defaults to 50 and is capped at 1000 |

`session_tail` defaults to the server's bound session in full mode. In the read-only
server there is no bound session, so `session` is required, and a tail runs only on the
Home.

### Write tools

Write tools need a session-bound server: the full session server directly, or the local
agent proxy forwarding to the Home. The read-only server refuses them. Session and fleet
writes check the lease token; a moved session's old surface gets a `refused` failure with
the takeover notice, and the write is not retried. Read tools keep working after a lease
loss.

| Tool | Arguments | Returns |
|---|---|---|
| `inbox_answer` | `id`, `answer` | The updated inbox item, with its parked job resolved |
| `job_add` | A `NewJob` document | The created job; its brief is written too |
| `job_pause` | `job`, `project`, `reason` | The parked job row |
| `job_retry` | `job`, `project` | The retried job row |
| `capacity_set` | `target`, `mode`, `override`, `reason` | The written capacity target |
| `tunnel_open` | `name`, `remote_port`, `local_port`, `host` | The opened tunnel; control machine only |
| `tunnel_close` | `name` | The closed tunnel; control machine only |
| `secret_request` | `name` | A one-time paste page URL and expiry; the secret value is never returned |
| `session_handoff` | `session`, `reason` | The capsule id and sequence |
| `session_context` | `turns` (read-only server: `session`, required) | A bounded, secret-free continuity capsule: title, project, open items, a summary of earlier turns and the last N turns (default 20, at most 50). See [`HARNESS-CONTINUITY.md`](HARNESS-CONTINUITY.md) |
| `session_append` | `role` (`user`, `assistant`, `note`; default `note`), `text`, `idempotency_key`, `origin` | `seq` and `duplicate`; a repeated key never writes twice; actor and origin are recorded |
| `session_resume` | `session`, `surface`, `takeover`, `limit` | The session, latest capsule, event tail and lease; takeover is Home-only |

### Continuity bridge tools

`session_context` and `session_append` are registered, so a GUI-only harness such as Claude
Desktop can continue a session through MCP alone. They are scoped to the session the server
was started with (`--session`, `--surface`, `--token-file`); neither takes a `session`
argument in the full server. Call shapes:

```json
{"name": "session_context", "arguments": {"turns": 20}}
{"name": "session_append", "arguments": {"role": "assistant", "text": "…", "idempotency_key": "turn-7", "origin": "claude-desktop"}}
```

- **Bound session required.** The full server refuses to start for a session that does not
  exist, and a bridge call re-checks it and answers `refused: no session is bound`. The
  read-only server has no bound session, so it lists only `session_context` (not
  `session_append`) and requires an explicit `session`; without one it answers
  `refused: … needs a bound session`.
- `session_context` returns a capsule capped at 32 KiB with vault values and key-shaped
  words redacted; it never returns the lease token.
- `session_append` checks the lease like every other write, records
  `session:<id>/surface:<id>` as actor and `origin` (default `mcp:<surface>`), and returns
  `{"session", "seq", "duplicate"}`; a repeated `idempotency_key` writes nothing.
- On a control machine they run on the home over the same SSH path as the other session
  tools. The paired-surface agent proxy serves both as well: a call is forwarded over the
  agent socket, the Home checks the surface token scopes and the live lease, and the same
  bridge runs there.

## Continuity instructions, the `session_takeover` prompt and `handoff-config`

Both the full server and the local agent proxy (not the read-only server) make switching a
session to an external MCP client (Antigravity, Claude Desktop, Cursor, Claude Code, OpenCode)
a one-line affair:

- **`initialize.instructions`** is a short, secret-free continuity protocol: call
  `session_resume` with `takeover: true`, read `session_context`, log each exchange with one
  `session_append` turn-pair call (`user_text` + `assistant_text`, or `turns: [{role, text}]`; a single
  `{role, text}` still works; per-entry keys derive as `<idempotency_key>:<n>`) and a unique
  `idempotency_key`, retain durable facts with `brain_retain` (`brain_reflect` to refresh), hand off
  cleanly when asked to park the session on Home, stop on `"Taken over by"`, ask before any
  public action, never read secrets.
- **`prompts` capability**: `prompts/list` returns one prompt, `session_takeover`, with an
  optional `session` argument. `prompts/get` returns the exact takeover message for the bound
  session and surface (the proxy reads the binding next to the agent socket). The text holds
  only session and surface ids, never a token or secret. An unknown prompt or a malformed
  `session` answers `-32602`.
- **Honest surface kinds**: pair with `--kind antigravity`, `--kind claude-desktop` or
  `--kind cursor`; the session shows as `Antigravity`, `Claude Desktop` or `Cursor` instead of
  `StackSpirit Chat` (the old `StackSpirit Chat`). Existing kinds and their wire/store strings are
  unchanged.
- **Client + form factor**: a client can also say where it runs. `--form-factor
  <desktop|ide|cli|web|mobile|api>` (or the one-value spelling `--kind antigravity-desktop`,
  `antigravity-ide`, `antigravity-cli`) on `surface pair` and `surface handoff-config` records
  it, so the session reads `Antigravity IDE · macbook`, `Antigravity CLI · macbook` and so on.
  The client stays in the surface `kind`; the form factor is its own optional `surfaces.form_factor`
  column (added idempotently on open), so a new client or form factor never needs another SQL
  `CHECK` migration. A form factor is accepted on `antigravity`, `opencode`, `claude-code` and
  `cursor`; kinds that already name one (`opencode-cli`, `claude-desktop`, `desktop`) take none.
  Upgrade an existing legacy `chat` or `antigravity` surface with
  `stackspirit surface migrate-identity --set <surface-id>=antigravity-desktop`.
- **`clientInfo` hint**: `initialize.params.clientInfo.name` (for example `antigravity-ide`,
  `agy`, `Claude Code`) is read and echoed back as `result._meta["stackspirit/client"]` with
  `client`, `form_factor` and `label`. It is a display hint only: it is never stored, never
  compared with a token and never changes what the surface may do. An unrecognised name gets no
  hint.

`stackspirit surface handoff-config --client <antigravity|claude-desktop|cursor|claude-code|opencode>
(or `--kind antigravity-ide`) [--form-factor <ff>] --surface <id> [--agent-socket <path>] [--session <id>] [--json]` prints the ready-to-paste
client JSON, the config file to put it in (for example `~/.gemini/config/mcp_config.json` for
Antigravity) and a one-line trigger prompt. It runs locally with no home database: the socket
defaults to `agent.sock` in the local agent state directory and the command to the running
`stackspirit` binary. The snippet never contains a token; the proxy reads the surface token
from the agent state.

`stackspirit plugin install antigravity [--surface <id>] [--dir <dir>] [--dry-run] [--force]`
writes the bundled Antigravity plugin (`plugins/antigravity/`: manifest, README and a rendered
`mcp_config.snippet.json`) into its own directory and never edits `mcp_config.json`; see
[MCP-APP-UI.md](MCP-APP-UI.md) for the decision.

## The fleet dashboard

`fleet_dashboard` is the zero-secret summary a model or a terminal can read directly. It
renders the live snapshot and capacity report as:

1. a `# StackSpirit fleet — <home>` heading and a supervisor/source/fetched/freshness line;
2. a fenced `text` block with supervisor status, worker slots, CPU, RAM and disk gauges in
   ten-cell ASCII form (`[####------]`), and the open inbox count;
3. a Projects table with state, running, ready and blocked counts;
4. a Brakes list when a brake is active, and a cluster line when worker nodes are online.

The optional `project` argument restricts the snapshot to one project; the arguments stay
optional so an entrypoint can launch the tool with `{}`. The `content` array holds one text
item of Markdown for text-only models and CLI harnesses, so a client does not need to parse
gauges or tables. The same result also carries `structuredContent`.

The tool definition carries:

```json
{
  "ui": { "resourceUri": "ui://stackspirit/fleet-status" },
  "com.google.antigravity/ui": {
    "entrypoints": [
      { "type": "aux_pane", "title": "StackSpirit" },
      { "type": "global", "title": "StackSpirit" }
    ]
  }
}
```

as `_meta`. The first key links the MCP Apps resource; the second is the additive
Antigravity pane and global entrypoints, which other clients ignore.

### `structuredContent` and `fleet_ui_state`

`fleet_dashboard` and `fleet_ui_state` return the same live-now JSON object (no history):

| Key | Value |
|---|---|
| `mode` | `"read_only"`, `"session"` or `"proxy"`: the server mode that produced it |
| `project_scope` | The `project` argument, or `null` for the whole fleet |
| `snapshot` | The `fleet_status` `FleetStatus` (Home health, projects, running workers, queue cards, surface leases/sessions) |
| `capacity` | The `capacity_report` document, or `null` when it could not be read |
| `queue` | The `fleet_queue` rows (queued and waiting jobs) |
| `inbox` | The open `inbox_list` items only; answered and dismissed items are never included |

It is built from those four existing read tools, so it holds no token, lease token, secret
value or `.env` content; it exposes exactly what `fleet_status`, `capacity_report`,
`fleet_queue` and `inbox_list` already return. `fleet_ui_state` exists so the MCP App can
refresh everything in one request, well under Antigravity's four-in-flight cap. It is marked
app-only, so a host keeps it out of the model's toolset. Both tools are strictly read-only:
all changes stay in the global or project orchestrator chat.

## The `ui://stackspirit/fleet-status` resource

All three servers (including the proxy) list one resource:

| Field | Value |
|---|---|
| URI | `ui://stackspirit/fleet-status` |
| Name | `StackSpirit fleet status` |
| MIME type | `text/html;profile=mcp-app` |
| Contents | One `text` item containing a complete HTML document |

The `initialize` result advertises `capabilities.resources` with `listChanged: false` and
`subscribe: false`. `resources/list` returns that one resource; `resources/read` returns the
rendered widget for its URI and a resource-not-found error for any other URI. The widget is
self-contained Meadow HTML: inline CSS and one inline script, no remote font, image or
stylesheet, and no network fetch. The home and read-only servers render the current facts
server-side; the proxy serves a data-free shell locally, with no Home round-trip. In an MCP
Apps client the script does the `ui/initialize` handshake, then polls the app-only
`fleet_ui_state` tool every ten seconds and writes the result with `textContent` only. It
calls no other tool and performs no writes. Its only control is a local Fleet / Worker Graph
view toggle, which changes presentation only and sends no request. The gauges show CPU and
Disk as percentages with capacity details; the Worker Graph is a read-only rendering of the
same `fleet_ui_state` data. No token, path, host name or endpoint is rendered.

A client must support MCP Apps UI resources to display it: it reads the tool's
`_meta.ui.resourceUri`, calls `resources/read`, and renders the
`text/html;profile=mcp-app` content in its app view. A plain MCP client still receives the
Markdown from `fleet_dashboard`; it simply does not render the widget.

## The local agent proxy

The proxy is the agent-node mode:

```sh
stackspirit mcp --agent-socket <socket> --surface <id>
```

It answers `initialize`, `server/discover`, `ping` and `tools/list` on the node, then
forwards each `tools/call` as a typed request over the agent socket served by
`stackspirit agent run`. The Home checks the surface token scope and the live lease and
runs the same core path as its own server. The proxy never opens a store, reads a secret,
or prints an argument value, token or absolute local path.

The proxy advertises the tools it can serve. It keeps the fleet reads, `fleet_dashboard`,
`fleet_ui_state`, `inbox_answer`, `job_add`, `job_pause`, `job_retry`, `capacity_set`,
`session_handoff`, `session_resume`, `session_context` and `session_append`; it hides
`tunnel_open`, `tunnel_close`, `secret_request` and the CLI-only control tools.

It advertises the `resources` capability and answers `resources/list` and `resources/read`
for `ui://stackspirit/fleet-status` itself. `fleet_dashboard` and `fleet_ui_state` are
composed on the Mac from four forwarded reads (`fleet_status`, `capacity_report`,
`fleet_queue`, `inbox_list`) with the same builder the other modes use, so the payload is
identical and the Home executor needs no new tool. If the agent socket is absent the call
fails with `home_offline` like any forwarded read.

## Safety

Both the Markdown tool and the HTML widget use one renderer and the same zero-secret
facts:

- No token, lease token, secret name or secret value is read or rendered.
- Every dynamic HTML field is escaped (`&`, `<`, `>`, `"`, `'`), so a hostile snapshot
  value cannot open a tag or attribute.
- Markdown values escape table and formatting metacharacters and fold newlines; values
  inside the ASCII code fence drop backticks and control characters. A crafted project
  name cannot break the table or the fence.
- The dashboard payload contains the Home name, supervisor state, counts, host gauges,
  project names, job cards, brake details and cluster counts. It does not carry a token,
  lease, secret, SSH target or project path.
- Both surfaces are read-only. Rendering either one never writes the database, opens a
  tunnel, requests a secret, answers an inbox item or starts a job.
- The read-only server never serves a write tool: the front door answers JSON-RPC
  `-32601` and the backend refuses the same calls again if reached directly.

- `structuredContent` carries the same `FleetStatus` as `fleet_status`, including project
  paths on the Home; it is secret-free but not path-free.

The runtime test suite crafts a hostile supervisor version and asserts that the widget
escapes it rather than emitting a live script tag. The same suite covers the resource list
and read path, the read-only tool set and the proxy's filtered catalogue.

## Limits and planned work

- The local stdio server is the shipped MCP surface for this tree. The **Account OAuth**
  entry in **Connect to StackSpirit** points at the hosted
  `https://mcp.stackspirit.io/mcp` endpoint; that hosted path is implemented in the UI,
  but it has not had an owner-run verification pass in this release.
- On a control machine, fleet reads can fall back to the cached snapshot and report
  `stale`; the dashboard shows the same freshness marker.
- MCP Apps rendering depends on the client. The widget is read-only with no write controls; its only control is the local
  Fleet / Worker Graph view toggle.

## See also

- [`README.md`](../README.md) — install, surfaces and the documentation index.
- [`docs/ORCHESTRATOR-CHAT.md`](ORCHESTRATOR-CHAT.md) — how a local orchestrator registers
  the `stackspirit mcp --agent-socket` server with the bundled engine.
- [`docs/HARNESSES.md`](HARNESSES.md) — the harness registry and one-click sign-in on this
  Mac or the saved Home.
- [`SECURITY.md`](../SECURITY.md) — the security model, secret handling and reporting
  route.
- [`runtime/README.md`](../runtime/README.md) — the runtime CLI, daemons, MCP and packaging.
