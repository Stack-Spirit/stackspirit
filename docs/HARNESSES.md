# Harnesses

The Universal Harness Registry describes the coding harnesses StackSpirit can launch on
this Mac or the connected Home VPS: how to install one, how to sign in, whether it can
back the embedded chat or only run as a stock CLI worker, and what the owner should know
about API-key versus subscription terms.

The registry has one explicit capability split, `HarnessSurface`:

| Wire value | Meaning |
|---|---|
| `orchestrator_and_workers` | OpenCode HTTP or an official ACP / Codex app-server harness that can back the embedded chat and run workers. |
| `workers_only_terminal` | A stock CLI shown in the terminal worker view. StackSpirit never wraps its consumer OAuth sign-in in the embedded chat. |

`HarnessManifest.surface` is authoritative. `supports_embedded_chat` remains a legacy
mirror (`true` exactly for `orchestrator_and_workers`) so older bridge payloads stay
readable, and validation rejects a manifest where the two disagree. A `cli-pty`
protocol must also be `workers_only_terminal`; an orchestrator cannot be a terminal
screen-scraper.

It is reachable at **Settings → Harnesses** in the desktop app and is backed by
`spirit-core`. It is real, not a mock: the desktop host reads the registry, probes both
targets, and owns the one-click sign-in child processes. The panel is desktop-only for
connect. Preview mode lists the built-in presets and refuses every probe, change and
connect with a typed `preview_unavailable` error; the read-only Web bridge has no harness
surface at all. The reworked Settings panel and its card actions are implemented in the
desktop code but owner-run pending; this page records code-level behaviour, not an owner
verification pass.

## Where to find it (desktop Settings)

Settings is a centered modal over the shell, not a separate page: Esc, the close button
or a backdrop click returns to where you were. Its left rail has seven top-level items:
**General** (theme, appearance and workspace defaults), **Account**,
**Server & Machines**, **Harnesses**, **Your CLIs**, **Your MCPs** and
**Connect to StackSpirit**. The harness registry is the **Harnesses** item. The MCP
server itself is documented in [`MCP.md`](MCP.md); this section only maps the desktop
controls.

**Harnesses** lists every built-in preset and valid custom manifest in one list.
**OpenCode is pinned first** and shows **Connected · always on** for both targets (it
has no target dropdown and no Disconnect; the host refuses to disconnect the bundled
engine). The rest follow the shared popularity list: Claude Code, Codex, Cursor,
Antigravity, Gemini CLI and Grok Build first, then the other built-ins, then custom
manifests. Each card shows an inline brand icon (`HarnessIcons.tsx`), the name, a
machine badge for where it is connected (**Both**, This Mac, Server or none), one concise
status line for **Local · this Mac** and (when connected) the Home VPS, and an
**Orchestrator + Workers** or **Workers** capability chip. Connection state is persisted:
the panel reads the last saved states through `loadCachedHarnesses` without probing, and
the **Rescan** button in the panel header re-probes every harness on both machines
(`probeHarnesses`), persists and shows the result. Every other card has a target
dropdown (**Both** by default, **This Mac**, and **Server** while a Home is connected) and
a **Connect** button; when the harness is already connected on the chosen target the
button becomes **Disconnect** (`disconnectHarness`, which detaches on that scope).
**Connect** is desktop-only; with **Both** it signs in on each missing side in turn. The
OpenCode card also contains its **Providers** manager. A top banner
explains the StackSpirit MCP + worker model. The panel probes both targets; a bounded
probe failure shows **Check failed** with a **Retry** action. When the Local
binary is missing, the card shows the manifest's install command and never runs it
automatically; when a harness is installed but needs a sign-in, the card offers
**Sign in** (or **Sign in on <Home>**) and runs the harness's own login in the embedded
terminal. The bundled OpenCode card shows **Ready · bundled engine** only when the host
probe proves the bundled engine healthy with a connected provider.

The **Add your own harness** card offers **Add custom harness** and, when chat is
available, **Ask Global Orchestrator / Local Chat to help add**. The form selects a
Surface and Protocol together. **Orchestrator + Workers** defaults the protocol to
`acp`; **Workers Only** forces `cli-pty`. Changing the protocol updates the surface the
same way, so a custom manifest cannot claim a terminal protocol as an embedded-chat
orchestrator. The
form also records the install and shell-free sign-in commands, auth modes, terms note,
docs URL, optional OAuth callback port and, for ACP orchestrators, the chat launch
arguments.

**Your CLIs** is one list of harness and developer CLIs with a `Mac:` and a `Server:`
status pill per row. It shows the saved scan first (`loadCachedClis`, never probes), and
**Rescan** refreshes it (`rescanClis`). Rows offer **Set up / Fix in Chat** and an
**Add CLI** hand-off.
**Your MCPs** lists only connected harnesses as expandable accordions for **This Mac** or
the Server (OpenCode and StackSpirit always, the rest from `loadCachedHarnesses`
filtered by machine). Each row shows a brand icon, name, `Mac` / `Server` / `Both`
badge and attached-MCP count; expanding it shows the attached MCPs with Detach, an
attach picker and **Ask chat to add one** (`listHarnessMcps`, `toggleHarnessMcp`).
**Connect to StackSpirit** shows one universal `mcpServers` snippet with **Copy config**
(copy-only), a **Local (stdio)** / **Account OAuth** toggle, **Ask Chat to set it up**
and a `stackspirit` CLI install/**Verify** check. See [`MCP.md`](MCP.md) for the
server, its tools and client setup.

**Server & Machines** is where a Home server is added, re-pinned or removed, an
Always-On Machine is connected through the optional encrypted relay, and server secrets,
password login and the folded engine/capability checks are managed. See
[`HANDOFF-DESKTOP-UI.md`](HANDOFF-DESKTOP-UI.md) §3 for the SSH and server-secret model.

**Account** is the optional StackSpirit sign-in: it syncs Always-On Homes and opens the
Managed Homes catalog. Local and SSH servers need no account. See
[`STRATEGY.md`](STRATEGY.md) §4.

## Where it lives

| What | Where |
|---|---|
| Panel | `packages/spirit-ui/src/next/HarnessesPanel.tsx`; mounted by `packages/spirit-ui/src/next/SettingsView.tsx` |
| Bridge contract | `packages/spirit-ui/src/bridge/SpiritBridge.ts` (`HarnessesSurface`, `SpiritBridge.harnesses`) and `packages/spirit-ui/src/bridge/wire.ts` (DTOs) |
| Desktop adapter | `apps/spirit-desktop/src/bridge/TauriBridge.ts` (`harnesses`) |
| Tauri commands | `apps/spirit-desktop/src-tauri/src/harnesses.rs` (`harnesses_list`, `harnesses_save_custom`, `harnesses_delete_custom`, `harnesses_probe`, `harnesses_connect_start`) |
| Core registry | `crates/spirit-core/src/harnesses/` (`manifest.rs`, `probe.rs`, `store.rs`, `toml.rs`, `acp.rs`) |
| Tests | `packages/spirit-ui/src/test/next/harnessesPanel.test.tsx`, `packages/spirit-ui/src/test/next/harnessSettings.test.tsx` |
| Preview | `MockBridge.harnesses` lists the built-in presets; every other call fails with `preview_unavailable` |

The bridge namespace is optional: presence is the capability. It exposes `list`,
`saveCustom`, `deleteCustom`, `probe` and `connectStart`.

## Built-in presets

Built-ins ship in code and are read-only. OpenCode is the documented default
(`DEFAULT_HARNESS_ID`); the panel does not pin it, but orders every card by the
popularity list above. A custom file may not reuse a built-in id.

**Orchestrator + Workers (ACP / Embedded Chat)**

| id | Name | Binary | Protocol | Auth modes |
|---|---|---|---|---|
| `opencode` | OpenCode | `opencode` | `opencode-http` | API key |
| `cursor-cli` | Cursor CLI | `agent` | `acp` | subscription |
| `github-copilot` | GitHub Copilot | `copilot` | `acp` | subscription |
| `auggie` | Auggie | `auggie` | `acp` | subscription |
| `kiro` | Kiro | `kiro-cli` | `acp` | subscription |
| `goose` | Goose | `goose` | `acp` | API key |
| `codex` | Codex | `codex` | `codex-json` | API key, subscription |
| `cline` | Cline | `cline` | `acp` | API key |
| `kilo` | Kilo Code | `kilocode` | `acp` | API key |
| `qwen-code` | Qwen Code | `qwen` | `acp` | API key, subscription |
| `mistral-vibe` | Mistral Vibe | `vibe` | `acp` | API key |
| `kimi-code` | Kimi Code | `kimi` | `acp` | subscription |
| `minimax-code` | MiniMax Code | `minimax` | `acp` | API key |
| `glm-agent` | GLM Agent | `glm` | `acp` | API key |
| `pi-acp` | Pi ACP | `pi` | `acp` | API key |
| `devin-cli` | Devin CLI | `devin` | `acp` | subscription |
| `factory-droid` | Factory Droid | `droid` | `acp` | subscription |
| `grok-build` | Grok Build | `grok` | `acp` | subscription |
| `junie` | Junie | `junie` | `acp` | subscription |

**Workers Only (Stock CLI Terminal View)**

| id | Name | Binary | Protocol | Auth modes |
|---|---|---|---|---|
| `claude-code` | Claude Code | `claude` | `stream-json` | API key, subscription |
| `gemini-cli` | Gemini CLI | `gemini` | `acp` | API key, subscription |
| `antigravity` | Antigravity | `antigravity` | `cli-pty` | subscription |
| `aider` | Aider | `aider` | `cli-pty` | API key |
| `crush` | Crush | `crush` | `cli-pty` | API key |
| `amp` | Amp | `amp` | `cli-pty` | subscription |

`surface` records whether a preset is an orchestrator/worker backend or a stock CLI.
Each card carries the **Orchestrator + Workers** or **Workers** chip. A **Workers** card
does not claim a chat transport. Claude Code and Gemini CLI keep
their structured worker protocols (`stream-json`, `acp`) but are deliberately not
embedded-chat surfaces because their consumer OAuth must stay in their own CLI.

## Protocols

| Wire value | Meaning |
|---|---|
| `opencode-http` | OpenCode's local HTTP server |
| `acp` | Agent Client Protocol over stdio |
| `stream-json` | Claude Code's stream-json output |
| `codex-json` | Codex CLI's JSON output; the embedded transport uses `codex app-server` |
| `cli-pty` | An interactive CLI owned through a pseudo-terminal |

The protocol is a manifest fact and is copied into every probe result, together with the
surface, so a stale renderer cannot relabel a harness.

## API key versus subscription terms

`auth_modes` accepts `api_key`, `subscription` or both. `tos_note` is the
plain-language distinction the custom-harness form records:

- **API key (BYOK)**: the provider's API billing and terms apply. StackSpirit never
  assumes a consumer subscription is the same product.
- **Subscription sign-in**: the vendor's consumer terms apply, and third-party or
  automated use may be restricted. This is why the preset notes call it out explicitly
  for Claude Pro/Max, ChatGPT, Google and Cursor.

StackSpirit records and validates the note; the reworked Settings cards do not render
it. The panel does not accept vendor terms for the owner, choose an auth mode for a
harness, or turn a subscription login into an API key. The note is part of the manifest
and is validated like every other text field.

## Continuity matrix

Each manifest declares an ordered `continuity` list: how far StackSpirit can continue a
session in that harness. History display never depends on it (it always comes from the
home session log). The tiers, the proof needed to claim one and the exact UI sentences are
in [`HARNESS-CONTINUITY.md`](HARNESS-CONTINUITY.md).

| Harness | `continuity` | UI sentence |
|---|---|---|
| OpenCode | `native_resume`, `mcp_bridge` | Continues natively |
| Claude Code | `native_resume`, `transcript_read` | Continues natively |
| Claude Desktop (MCP client, no manifest) | `mcp_bridge` | Continues with context |
| Every other built-in | `capsule_seed` | New conversation with context |

Claude Desktop has no public session API and an opaque local store that StackSpirit never
scrapes; it continues only through the `session_resume`, `session_append`, and `workspace_*` MCP
tools.

### Runtime capability matrix (`harness_capabilities`)

Both `spirit_core::harnesses::harness_capability_matrix()` and the MCP `harness_capabilities`
tool expose live placement and remote-chat capabilities per harness:

- **`opencode`:** `placement` includes `Home`; `remote_chat_mode` is `native_http_sse`;
  `supports` has `streaming`, `stop_mid_turn`, `image_attachments`, and `survives_laptop_sleep`
  all `true` when bridged over `HomeTransport`.
- **`claude-desktop`:** `placement` is `local_surface_only`; `remote_chat_mode` is
  `mcp_surface_only`.

See [`UNIVERSAL-SESSIONS.md`](UNIVERSAL-SESSIONS.md) for the full Universal Sessions and
HomeTransport contract.

## Custom manifests

Owner-defined manifests live in one strict TOML file per harness:

```text
~/.stackspirit/harnesses/<id>.toml
```

`<id>` must be 1-64 lowercase ASCII letters, digits or hyphens, start and end with a
letter or digit, and match the file stem exactly. Built-in ids are reserved. The file is
written atomically with owner-only permissions (`0700` directory, `0600` file on Unix).

The format is a deliberately small top-level TOML subset: `key = value` with strings,
booleans, integers and string arrays only. Tables, dotted keys, multi-line values and
unknown fields are rejected. In particular there is no `api_key`, `token`, `password`
or `oauth_token` field, so a credential cannot be smuggled into the registry. Free-text
fields also reject obvious secret material such as a private-key block or a provider key
prefix.

Example:

```toml
id = "my-harness"
name = "My Harness"
binary = "my-harness"
install_cmd = "npm install -g my-harness"
auth_cmd = "my-harness login"
chat_argv = ["acp"]
continuity = ["capsule_seed"]
protocol = "acp"
surface = "orchestrator_and_workers"
supports_embedded_chat = true
auth_modes = ["api_key", "subscription"]
tos_note = "API-key use follows the provider's API terms. Subscription sign-in follows its consumer terms and may be restricted."
docs_url = "https://example.com/docs"
oauth_callback_port = 1455
builtin = false
```

`chat_argv` is the shell-free argument array (after `binary`) that starts the harness for
the embedded chat. It is only for orchestrator harnesses (`orchestrator_and_workers`, never
`cli-pty` or workers-only), at most 16 arguments of 128 characters each, with no whitespace,
quotes, shell operators or control characters. Empty or omitted means the launch is not
configured yet; StackSpirit never guesses a flag. No credential may appear in it. The
built-in ACP presets use their own documented launch command where known (`goose acp`,
`agent acp`, `copilot --acp`, `auggie --acp`, `kiro-cli acp`) and stay empty otherwise.
This field alone does not wire a chat transport.

`continuity` is an ordered list of `native_resume`, `transcript_read`, `capsule_seed`,
`mcp_bridge` (that order, no repeats, no unknown names). Omitted means `["capsule_seed"]`;
`continuity = []` declares a display-only harness. Do not declare `native_resume` for a
harness unless the proof in [`HARNESS-CONTINUITY.md`](HARNESS-CONTINUITY.md) exists.

`surface` is written by every new save. A custom file from before the split may omit it;
the loader then derives the surface from `supports_embedded_chat` instead of rejecting
the file. If both fields are present they must agree, and `protocol = "cli-pty"` must be
`surface = "workers_only_terminal"`.

`builtin` must be false or omitted. An invalid custom file is skipped with a safe
warning in `HarnessListView.warnings`; one broken file does not block the built-ins or
the other custom entries. The panel never shows file contents.

## Probe and connect plan

`list` returns the built-in presets first, then valid custom entries sorted by id, plus
one safe warning per skipped file. The Settings panel re-orders the cards by popularity;
the bridge order is unchanged.

`probe({ id, target })` asks only two safe questions, with an 8-second timeout:

1. Does `<binary> --version` answer on this Mac or on the Home VPS over the saved SSH
   connection? The first safe line is control-character-stripped, redacted and capped at
   120 characters.
2. Does the harness's own non-interactive status command report a stored sign-in?
   StackSpirit runs only `opencode auth list`, `claude auth status` or
   `codex login status`; any other harness reports `unknown` and the panel says the
   sign-in state cannot be proven non-interactively. No credential file is read.

The result is path-free: `binary` is `found`, `missing` or `unknown`, `auth` is
`configured`, `missing` or `unknown`, and `readiness` is the shortest honest summary
(`ready`, `install_required`, `auth_required` or `unknown`). `auth_detail` and warnings
are fixed copy or redacted text, never raw command output.

`probe` also returns the display-safe connect plan:

- `install_command` only when the binary is missing; the panel shows it and never runs
  it automatically.
- `auth_command` only when the binary is present and the manifest's `auth_cmd` parses as
  shell-free argv. Quotes and shell control operators are rejected, not interpreted.
- `requires_loopback_forward` / `forward_port` for a Home VPS sign-in that needs an OAuth
  callback.

### The temporary loopback SSH forward

Some harnesses print an OAuth callback on `127.0.0.1:<port>`. When such a harness is
connected on the Home VPS, the desktop host starts

```text
ssh -N -L 127.0.0.1:<port>:127.0.0.1:<port> ...
```

with the same app-private `known_hosts`, strict host-key checking, identity file,
batch mode and timeouts as every other remote command, plus
`ExitOnForwardFailure=yes`. It waits up to 8 seconds for the local port to accept a
connection. There is no manual tunnel.

The host then opens the manifest's sign-in command in the embedded terminal (`ssh -tt` for
the Home VPS); the browser URL it prints is a clickable link in that terminal. If the
manifest has no runnable sign-in command, the host opens the harness's documentation
instead. The forward is kept in host state and torn down when the login reports back
(`harnesses_connect_finish`) or the app exits. A second sign-in for the same harness and
target replaces a stale forward. See [`HARNESS-PROVIDERS.md`](HARNESS-PROVIDERS.md).

### What sign-in does (and does not)

Sign-in runs the harness's own login in the embedded terminal on the chosen target and
re-probes auth when it exits. For a Home VPS sign-in that needs an OAuth callback, the host
also runs the temporary loopback forward described above. See
[`HARNESS-PROVIDERS.md`](HARNESS-PROVIDERS.md) for the provider browser and what
`connected` may claim.

The embedded chat transport still runs on the bundled OpenCode engine. An
`orchestrator_and_workers` manifest says the harness could back that transport, but the
reworked panel has no chat-transport selector and does not switch chat to it: choosing a
non-OpenCode harness as the chat transport is not wired yet. Worker-only harnesses are
unaffected — they are for jobs, not chat, and each card is labelled **Workers**.

The capability table above describes the manifest field and its intended meaning, not a
live chat-transport selector. A successful sign-in is not a chat switch.

See [`HARNESS-CHAT.md`](HARNESS-CHAT.md) for the transport-agnostic design of the next
phase: the selection model, the adapter contract for the four chat protocols, the safety
gates and the phased plan. It is a design only, and the first protocol is still an open
owner choice, so no transport is live.

## ACP client core

`crates/spirit-core/src/harnesses/acp.rs` is the reusable ACP stdio JSON-RPC 2.0 client.
It implements the core handshake and turn framing:

- `initialize` with newline-delimited JSON-RPC 2.0 and `protocolVersion: 1`. The client
  advertises **no** `fs/*` or `terminal/*` capabilities.
- `session/new` with a working directory and no MCP servers; the returned native session
  id is kept in the client.
- `session/prompt` with one text content block.
- Streaming `session/update` notifications delivered to an `AcpObserver` in arrival
  order; known text/tool/plan variants are typed and an unknown kind stays `Unknown`.
- `session/request_permission`: the observer chooses `allow_once`, `allow_always`,
  `reject_once`, `reject_always` or cancel. The default is cancel, never auto-approve. A
  missing matching option sends `cancelled` instead of guessing.
- `session/cancel` as a notification.
- Bounded reads (1 MiB per line), a 30 s request/read deadline and a 10-minute prompt
  deadline. JSON-RPC errors become typed `parse` failures; raw payloads are not echoed.

`AcpClient::spawn` owns one child with piped stdin/stdout, no captured stderr and
`kill_on_drop(true)`; `shutdown` closes stdin and reaps it. `AcpClient::from_io` is the
hermetic seam used by deterministic mock-process tests in `acp.rs` and
`crates/spirit-core/tests/harnesses.rs`. The client only reads auth-method **ids** from
`initialize`; any accompanying metadata is discarded. It never reads a credential file
and never extracts, stores or logs a provider OAuth token.

This is core plumbing, not a live chat selector. Wiring an ACP harness into the embedded
chat, the selection UI and permission policy is still the phased work described in
[`HARNESS-CHAT.md`](HARNESS-CHAT.md).

## Security limits

- The manifest schema has no secret field, unknown fields are rejected, and free-text
  fields reject obvious secret material. No key, token, password or private key is
  stored by this feature.
- The ACP client never reads a credential file, never puts a credential in argv or the
  environment, and keeps only safe auth-method ids from `initialize`. A provider OAuth
  token is never extracted or stored, and worker-only consumer sign-in is never wrapped
  in the embedded chat.
- Probing never reads a harness credential file and never prints a credential value. The
  only auth checks are the three safe status commands listed above; their output is
  reduced to a fixed readiness description.
- Probe results carry no local path, known_hosts path, identity path, SSH target or raw
  command output. The renderer receives only the safe view.
- One-click sign-in is desktop-only. Preview lists the built-ins and returns
  `preview_unavailable` for `saveCustom`, `deleteCustom`, `probe` and `connectStart`; it
  never fakes a probe result, a saved file or a running sign-in. The Web bridge omits
  the namespace.
- The forward binds loopback only and is owned by the host. The app never asks the owner
  to run `ssh` or copy a callback URL between machines.
- `docs_url` must be `https://`. The browser opener additionally refuses non-loopback
  plain HTTP.

Provider keys still belong in the harness's own store, the local OS keychain, or StackSpirit's
`stackspirit secret` vault for server-side use. See [`SECURITY.md`](../SECURITY.md) and
[`HANDOFF-DESKTOP-UI.md`](HANDOFF-DESKTOP-UI.md) §3–§4.
