# Harness providers and Connect

Settings → Harnesses has exactly two actions, and they never mix:

| Action | Scope | What it does | Where the secret lives (name only) |
|---|---|---|---|
| **Harness sign-in** (`Connect on this Mac` / `Connect on <Home>`) | One per *harness* (OpenCode itself, Claude Code, …) | Runs the harness's own login (`auth_cmd`) in the embedded terminal. | The harness CLI's own credential store; StackSpirit never reads it. |
| **Provider credential** (`Add key` / `Manage` on a provider row) | One per *provider inside* a harness (OpenCode: Anthropic, DeepSeek, …) | Enters that provider's API key (OAuth only if the provider requires it). | This Mac's OpenCode provider-key file (`~/.local/share/opencode/auth.json` semantics) via the engine. Never sent to the server. |

A provider action **never** runs `opencode auth login` or any other harness login. Provider
keys can be added without a harness sign-in; the OpenCode card says so. This note is the
model behind both. Registry, probe and manifest details are in [`HARNESSES.md`](HARNESSES.md);
the terminal itself is in [`EMBEDDED-TERMINAL-PLAN.md`](EMBEDDED-TERMINAL-PLAN.md).

**One surface.** OpenCode's providers appear once, inside its card ("Inside OpenCode"): a
search field and a single scrollable list, free-first, each row with model count, auth mode
and state (`connected`, `available`, `unavailable`). Other harnesses show a read-only list
from their manifest and probe, with no per-provider button.

## The catalog

| Harness | Source of the provider list |
|---|---|
| `opencode-http` (OpenCode) | **This Mac:** the engine's own catalog (`/provider` and `/config/providers`, the same source the local chat uses), plus any name `opencode auth list` proved. **Home VPS:** only the names `opencode auth list` proved there; the desktop host has no engine catalog for the Home, so none is invented. |
| Every other harness | One entry: the harness itself, from the manifest (`auth_modes`) and what the probe proved. |

Each entry has a name, a model count (blank when the source cannot count), an **auth mode**
(`api_key`, `subscription`, `free`) and a **state**:

- `connected` — evidence below says so.
- `available` — known and usable once connected; nothing proves a sign-in.
- `unavailable` — the binary is missing or the target could not be reached.

Auth mode `free` means the engine reports free models for that provider and either it is
OpenCode's own provider or every model it lists is free. `subscription` is set only for
providers known to sign in with an account (currently GitHub Copilot); every other
OpenCode provider is `api_key`. Order is free+connected, connected, free+available,
available, unavailable, then name. A search field filters by name or id.

## What `connected` may claim

`connected` is never guessed. The only accepted evidence:

| Harness | Proof |
|---|---|
| OpenCode (engine) | The engine's own `connected` flag for that provider. |
| OpenCode (CLI) | `opencode auth list` exits 0 and prints a `●` bullet; the bullet's provider name is the proven provider. No credential file is read and no key is shown. |
| `claude` | `claude auth status` exits 0 and prints no "not logged in" marker. |
| `codex` | `codex login status` exits 0 and prints no "not logged in" marker. |
| Anything else | None. The harness has no safe non-interactive check, so its state is `available` and the panel says the sign-in is **unproven** (`Installed · sign-in unproven`). |

A login that exits cleanly is **not** proof by itself. After every login the host re-probes,
and only the probe can flip a provider to `connected`.

OpenCode's free models appear first and are already selectable. A saved provider key on this
Mac also shows that provider as `connected`, after the engine is re-read.

## Harness sign-in

Harness **Connect** (never a provider row) calls
`harnesses_connect_start`:

1. Probe the target. A missing binary is a typed `refused` error with the install command.
2. If an existing login is proven, the harness already shows it and no login is needed.
3. Build the login from the manifest's `auth_cmd` (shell-free argv, no quotes or
   operators). For OpenCode that is `opencode auth login`; the CLI offers no provider flag,
   and no provider is ever chosen from this path.
   Examples: `claude auth login`, `copilot login`, `agent login`.
4. Open it in the embedded `portable-pty` terminal, rendered with xterm.js:
   - **This Mac:** the command runs directly.
   - **Home VPS:** `ssh -tt` with the app-private known_hosts, strict host-key checking and
     identity file. A manifest `oauth_callback_port` also gets the temporary loopback
     forward so the browser callback reaches the Home.
   OAuth URLs are clickable, device codes and pasted keys go straight to the PTY; StackSpirit
   never reads them.
5. When the terminal exits, the renderer calls `harnesses_connect_finish` with the exit
   status. The host stops the forward, types the status (`classify_login_exit`: `0` is ok;
   any other status, or a terminal killed without one, is a `refused` error), and re-probes.
   The catalog refreshes from the new probe and the engine, so a successful login flips
   to `connected` without restarting the app.

A harness with no `auth_cmd` opens its documentation instead and reports no terminal. Closing
the terminal early reports `exit_code: null`, so the UI never waits without an event.
