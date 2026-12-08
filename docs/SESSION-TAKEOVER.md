# Explicit session takeover for orchestrator chat

Status: implemented in the desktop app, 2026-11-28. Phases 1–4 (`ss-170`,
`ss-171`, `ss-173`, `ss-174`) ship the writer manager, the Tauri/bridge surface,
the gated Take over/Release action and the lifecycle for an eligible co-located
home-hosted session. The eligibility probe gates every action. Takeover has
**not** been verified against a live co-located StackSpirit home: the owner-run §7.5
checks are unrun. Node-hosted sessions, including today's live Local chat, remain
read-only.

Audience: the core, bridge, UI and verification jobs that implemented takeover, the
StackSpirit owner, and the desktop reviewer.

Scope: how StackSpirit can become the writer of a StackSpirit orchestrator chat session
with `stackspirit orchestrator attach`, what the app must do with the child process and
the one-time grant, what the owner sees before and after, and what stays honestly
read-only. The OpenCode HTTP/SSE contract, the durable-log rule and the renderer
boundary in [`ORCHESTRATOR-CHAT.md`](ORCHESTRATOR-CHAT.md) do not change.

Non-goals: no loopback engine proxy, no hard fencing of a direct-engine writer,
no Server chat transport, no SSH attach, no node-side attach, no token
persistence, and no claim that the current live Local path can take a session
over.

## 0. Short version

- The chat is **read-only by report, by the composer and by core**. The chat
  header shows a chip when StackSpirit reports an owner, and `access: "read_only"`
  disables the composer. For a StackSpirit local orchestrator, `spirit-core` now holds
  the writer lease, checks it before every send, and rejects a send unless
  `writer.state === "held"` and `access === "owner"`. The watcher flips the
  session read-only and fences the running turn when another surface takes the
  lease. Setup and engine-backed sessions keep their app-owned path. The
  read-only history in §1 remains true for every session the probe cannot attach.
- StackSpirit 0.5.1's `stackspirit orchestrator attach <NAME> --holder … [--takeover]` is the
  only durable writer path for a desktop UI shipped today. It creates a
  `DesktopUi` surface, prints one grant, holds the lease while its stdin stays
  open, heartbeats every 5 s, and releases on EOF. `--takeover` replaces a live
  lease after a 5 s drain when the session has an executor. Ownership is
  **cooperative**: it changes StackSpirit's lease row and notifies paired surfaces; it
  does not stop a UI that writes to the engine's HTTP API directly.
- **The topology is the limit, and one more shape is now supported (`ss-237`).**
  `stackspirit orchestrator attach` is a **home-side** command and still refuses a
  node-hosted orchestrator, because the home cannot heartbeat a node-local engine.
  The node-side answer is `stackspirit agent orchestrator attach <NAME> --surface
  <ID> [--takeover] [--label <TEXT>]`, which runs **on the agent's own machine**,
  prints one tokenless grant, holds a node-local lease (heartbeat every 5 s) while
  stdin stays open and releases on EOF or SIGTERM. `spirit-core` uses it only for a
  **co-located** orchestrator: the endpoint came from this machine's agent, its
  node is exactly the agent node the app is configured as connected to
  (`ChatWriterConfig::with_connected_agent`), the loopback URL is usable and the
  agent attach command exists. A node that is **remote** from the app, or any case
  where that test fails, stays `node_hosted` and read-only. The app must still not
  fake a takeover with `stackspirit session takeover` or by pretending `access` is owner.
- The design therefore has three honest deployment shapes:
  1. **Co-located home-hosted orchestrator** (the app and the StackSpirit home are on the
     same machine). `stackspirit orchestrator attach` holds the lease and the app can
     reach the loopback engine. This is the target implemented by Phases 1–4.
  2. **Co-located node-hosted orchestrator** (the app and the agent node that runs
     the orchestrator are on the same machine, for example the owner's Mac with
     `node: macbook`). `stackspirit agent orchestrator attach` holds a
     **node-local, cooperative** lease and the app talks to the loopback engine
     directly with the agent-reported `url`/`auth`: no SSH tunnel, no persisted
     secret, no token. The lease is not recorded in the home database, so the home
     and other machines do not see this app as the owner; only surfaces that read
     the agent's lease file or the agent attach command respect it. `--takeover`
     replaces a live lease after a 2 s bounded drain and the replaced holder exits
     on its next check (cooperative; it cannot stop a UI that writes to the engine
     directly).
  3. **Remote node-hosted orchestrator** (the node is another machine). No remote
     attach exists; the app stays read-only, shows why and offers no action. The
     deferred engine proxy only enforces an owner; it does not create one, so it is
     not a substitute.
- The app side is the same wherever a backend exists: one attach child per app
  process per chat session, no token in the renderer or on disk, a lease watcher
  that flips the window read-only when another surface takes over, and a release
  path that never leaves a stale lease on purpose.
- **Shipped phases:** `ss-170` added the core `ChatWriter`/`WriterLease` manager,
  capability probe, home endpoint fallback and fenced `send_turn`; `ss-171` added
  `chat_take_over`/`chat_release_writer`, the optional bridge methods and the Tauri
  registration plus exit hook; `ss-173` added the gated Take over/Release UI; and
  `ss-174` added the lease watcher, focus/resume/pre-send checks, turn fencing,
  log backfill, engine-restart reconnection and close/switch/window/quit release.
- **Remaining gates:** the owner must run the §7.5 real-StackSpirit checklist on a
  co-located home and on a co-located node (`ss-237`). The desktop's production
  provider must install the writer with `ChatWriterConfig::with_connected_agent`
  (its construction in `apps/spirit-desktop/src-tauri/src/state.rs` was outside the
  `ss-237` job); until it does, the live Local chat stays read-only with no action.
  A remote node-hosted orchestrator stays read-only.

## 1. Current state

> **Implementation note (2026-11-28):** §1.1–§1.4 record the read-only half as it
> shipped in `ss-152`/`ss-153` and remain the enforcement history. The writer path
> these subsections describe as missing is now implemented behind the eligibility
> probe: a StackSpirit local orchestrator send requires a held `WriterLease`, and a
> lost/replaced lease flips the view read-only. The read-only notice and the
> node-hosted behavior below still apply wherever the probe cannot attach,
> including today's node-hosted Local chat.

### 1.1 The read-only half

The ownership chip and read-only notice are real UI, backed by display-only StackSpirit
metadata:

| Piece | What it does today |
|---|---|
| `ChatOwnershipView` (`crates/spirit-core/src/engine/chat/model.rs`) | Safe display fields: `kind`, optional `label`, `holder`, `node`, `mode`, `state`, `activity`. No surface id, session id, epoch, lease timestamp or token. |
| `ChatAccess` (`model.rs`) | `"owner"` or `"read_only"`. The doc comment already says it is cooperative, not enforced. |
| `ChatSessionView.ownership` / `.access` | Optional owner and optional access on the TypeScript wire (Rust serializes a default `read_only`). An older bridge may omit both; the UI then keeps its old behavior. |
| Endpoint resolver (`crates/spirit-core/src/engine/chat/endpoint.rs`) | Parses StackSpirit's `owner` and `access`, keeps only the display subset, drops surface/log identity, epoch and lease timestamps, and treats an absent or unknown `access` as `read_only`. |
| `LocalChatProvider` (`crates/spirit-core/src/engine/chat/local.rs`) | Copies the owner and access into the session record and the view. It also keeps the endpoint URL, port, Basic credential and native session id core-only. |
| `ChatView` (`packages/spirit-ui/src/next/ChatView.tsx`) | Shows the header chip when `ownership` is present. When `access === "read_only"`, shows a calm notice naming the writer, disables the message field and Send, keeps the model picker locked, and changes the placeholder to the read-only reason. The notice deliberately has no button. |

The notice's current copy is:

> **<Holder>** is writing in this session. This window is read-only.
> Close the other window or end the CLI session to release it. This window
> becomes writable again when the session is free.

That is accurate for a surface that can release the lease. It is not a takeover
flow.

### 1.2 The separate worker-session takeover

The Meadow shell also has an ownership banner (`OwnershipBanner` in `ChatView.tsx`)
backed by `FleetView.session_owners`. Its **Take over** action calls
`bridge.sessions.takeoverSession`, which runs:

```text
stackspirit --json session takeover --kind chat --holder stackspirit --node <NODE> <SESSION>
```

That command builds a transient `chat` surface, calls StackSpirit's `takeover_inner`, and
prints a report. It returns **no token and starts no heartbeat**. The lease row is
written with a token that the caller never receives; it goes stale after 60 s.
This is a useful one-shot "stop the other surface writing" signal, but it is **not
a durable writer lease**. It must not be offered as the chat takeover action and
must not be used to pretend the composer is now writable. Do not use `stackspirit chat`
or `session lease --acquire` as a keeper for a desktop UI either: they create a
different surface and do not give this app a writer grant it can heartbeat.

The banner and the chat header can both be visible for a `global`/`project` chat.
Phase 3 kept their semantics separate; see §4.7.

### 1.3 What the pre-writer read-only state did not enforce

The gaps recorded for the pre-writer tree were:

| Gap | Evidence | Consequence |
|---|---|---|
| Core does not check `access` before a turn | `LocalChatProvider::send_turn` validates text, attachment, session and state, but not `record.access` | Any caller that reaches the Tauri command or the bridge directly can still send while the UI says read-only. |
| No writer lease is held | The app parses an endpoint and writes with the engine credential; it never attaches as a StackSpirit writer | The app cannot prove it is the owner, cannot release the lease, and cannot tell the difference between "no owner" and "another owner" beyond the display fields. |
| The endpoint is not re-checked during a turn | `open_orchestrator` resolves once; the event pump reconnects, not the ownership view | A takeover in another surface may go unnoticed until the chat re-attaches or the next endpoint read. |
| The direct-engine path bypasses StackSpirit | The app sends OpenCode HTTP requests with the endpoint credential | StackSpirit's lease is recorded, not enforced. The deferred loopback engine proxy is the eventual enforcement point. |
| The fleet takeover is one-shot | `session takeover` returns no token and starts no keeper | It cannot make this app the durable writer; the lease expires in 60 s. |
| The agent endpoint never reports an owner | `stackspirit agent orchestrator endpoint` cannot see the home DB and sets `owner: null`, `access: ReadOnly` | On today's live Mac path the chip has no holder and the composer is disabled even when nobody holds the session. |

### 1.4 The live Local path is node-hosted

The live node-hosted path reads exactly one command:

```text
stackspirit agent orchestrator endpoint <NAME> --json
```

Since `ss-170`, `StackspiritEndpointResolver` falls back to the home `stackspirit orchestrator
endpoint` only when the agent reports no local record; the live Mac path still
resolves through the agent command above.

The agent command reads the node's own `~/.stackspirit-agent/orchestrators/<NAME>/` state.
Its `endpoint()` builds `OrchestratorEndpoint` with `location: "node"`, then:

- `owner: None` — the agent cannot see the home database;
- `access: EndpointAccess::ReadOnly` — no caller surface identity;
- `url`/`auth` from the app's private `service.json`, when the host is live.

So a node-hosted Local session is `read_only` in this tree **until it is attached** (since `ss-237`, a co-located one can be attached through `stackspirit agent orchestrator attach`; the endpoint command itself is unchanged and still reports `owner: None`). That is
the live owner's Mac setup verified on 2026-11-19. The current UI therefore
disables the composer on that path; the read-only half is honest about the lack
of ownership but does not make the session writable. With `owner: None` and
`access: read_only`, the notice has no holder and falls back to "Another window";
that is a safe default, not evidence that a window exists.

StackSpirit 0.5.1's `orchestrator attach` refuses the same record:

```text
orchestrator <NAME> runs on a node; the home cannot heartbeat a node-local
engine, so it cannot be attached from here
```

Since `ss-237` the agent has `stackspirit agent orchestrator attach` for the
co-located case (§0). It keeps its lease in `orchestrators/<NAME>/attach-lease.json`
(0600), not in the home database, and `agent orchestrator endpoint` is unchanged
(no `--surface`, no owner). A remote node still has no attach: this is the gap the
rest of this document is careful not to hide.

### 1.5 Continuous orchestrator mirror (ss-240)

- **What is mirrored, and when (ss-240).** While an `opencode` orchestrator runs on a node,
  the node's agent bridge follows the app's local event stream and sends each completed
  turn to the home `session_events` as it happens: user messages, assistant messages, tool
  calls and results, and cost/usage. Each frame carries a stable native id, so the home's
  `native_events` index makes a restart, a reconnect or a repeated read add nothing. The
  bridge keeps a cursor and a private spool on the node (bounded, restart-safe, polled from
  the agent's frame loop; no busy loop). It is best effort: an unreachable home never stops
  the app or blocks the user's turn. Frames stay in the spool and are sent when the home is
  back; `stackspirit agent orchestrator doctor` reports `mirror_enabled` and
  `mirror_lag_secs` (`0` caught up, otherwise seconds since the home last accepted a frame).
- **One canonical session.** The home `sessions` row of the orchestrator is the session the
  app talks to: same `session_id`, same node and harness. When the app's native session
  changes (a project re-home, or a new native session), the bridge appends a note and a
  `session.executor` attach (reason `rehome` or `native-change`) and the home records the
  new id in `session_natives`, so the log stays continuous. `stackspirit session show <id>
  --json` and `stackspirit session export` treat the session like any worker session.
- **Still local only.** The app's own OpenCode store, partial streaming deltas (only completed
  messages are mirrored), the service URL and password, local paths (sent as project-relative
  path refs) and injected secret values (redacted before spooling). A session whose app is
  not `opencode`, or that has no paired surface, is not mirrored continuously;
  `stackspirit terminal release` (ss-230) still ingests a terminal-driven session.


## 2. Takeover mechanics

### 2.1 The command and the grant

The writer command is:

```text
stackspirit [--home <HOME>] --json orchestrator attach <NAME> \
  --holder <HOLDER> [--label <LABEL>] [--takeover]
```

- `--holder` is a non-empty name shown to other surfaces. StackSpirit uses the
  fixed `stackspirit`; the renderer never supplies it.
- `--label` is an optional friendly name such as `StackSpirit · <NODE>`. Core
  builds it from safe metadata; the renderer never supplies it.
- `--takeover` is passed only after the owner has confirmed replacing a live
  holder. A free session, or one whose owner is an expired job, attaches without it. A *stale interactive* owner is not free: a different surface's plain acquire or `SurfaceAttach` is refused until an explicit takeover or release (ss-278), so a dormant surface re-attaching after Mac sleep cannot silently steal the session. The owner's own surface may refresh its stale lease, and a running `stackspirit mcp --agent-socket` proxy sends an owner-only keepalive about every 20 s (it never acquires or takes over).
- `--node` is **not** an SSH redirect for `attach`; the CLI consumes it and the
  command works only on a home-hosted orchestrator. Do not pass it.
- `--json` keeps stdout machine-readable. The grant is printed once on stdout.
  The hold notice and the release warning go to stderr:

  ```text
  attach: holding ownership; close stdin to release
  warning: closing stdin releases the session; the UI loses write access
  ```

The grant is an `OrchestratorAttach`:

| Field | Meaning | StackSpirit handling |
|---|---|---|
| `surface_id` | The new `DesktopUi` surface id | Core-only; used for the lease watch and endpoint re-resolution. Never in a view, log or error. |
| `token` | One-time lease token | Secret. Parsed, then zeroized/dropped; the child holds the live copy. Never stored, logged or sent anywhere. |
| `owner` | `SessionOwner` with session id, surface id, kind, label, holder, node, mode, state, activity, epoch and timestamps | Only the display subset becomes `ChatOwnershipView`; the rest stays core-only. |
| `endpoint` | `OrchestratorEndpoint` with `access: "owner"`, loopback `url`, engine `auth`, native session id | Core-only transport data; validated and used for the chat's HTTP/SSE connection. |
| `expires_at` | When the lease goes stale if the child stops heartbeating | Diagnostic only; not shown as a countdown and not a token. |

A grant whose `endpoint.access` is not `owner`, whose `owner.session_id` is not
the expected StackSpirit session, or whose `endpoint.native_session_id` is not the chat's
native session is rejected and released before any write.

### 2.2 What the lease means

`stackspirit orchestrator attach` builds a `DesktopUi` surface and calls StackSpirit's
`LeaseGuard::acquire` with the optional takeover flag. The lease is the
one-row-per-session `leases` record:

- a heartbeat every 5 s;
- `STALE_AFTER` 60 s — a lease with no recent heartbeat is free;
- a monotonically increasing `owner_epoch` on every acquire or takeover;
- one live owner at a time.

With a live owner and `--takeover`, `takeover_inner`:

1. atomically replaces the lease and increments the epoch;
2. invalidates the old token immediately;
3. drains a running turn for up to `TAKEOVER_DRAIN_SECS = 5` when the session has
   an executor, then interrupts it and writes a capsule and a `switch` with
   `reason = takeover`;
4. appends one takeover note with the old holder, the new holder and the
   `ownership_conflict` stop notice;
5. leaves the old surface able to read (`session tail`, `session resume` without
   takeover, fleet reads and engine GETs);
6. sends `LeaseRevoked`/`LeaseLost` to a paired agent surface. A `stackspirit chat`
   ingest writer sees `IngestAck::LeaseRevoked` on its next line/heartbeat.

What it does **not** do:

- it does not rotate the engine's Basic password;
- it does not close a UI's direct HTTP connection;
- it does not stop an OpenCode window that talks to the engine directly.

A `DesktopUi` attach child does not receive a `LeaseRevoked` frame. Its heartbeat
thread simply stops when the stored token no longer matches, while the CLI keeps
waiting for stdin. **The app must detect revocation itself** (§2.5); waiting for
the child to report it would leave the composer enabled against a lease it no
longer holds.

A job owner is handled separately: an expired job lease, or a live one with
`--takeover`, is fenced through `dispatch::fence_job_owner`, the run is closed,
the job stays `ready`, and the takeover note is recorded. A takeover of a job is
explicit, never silent.

### 2.3 Where it runs

| Orchestrator location | Engine endpoint source | StackSpirit 0.5.1 attach | StackSpirit takeover |
|---|---|---|---|
| Home-hosted, app co-located with the home | `stackspirit orchestrator endpoint <NAME> --json`, loopback URL/auth | **Yes** | **Yes** — this design |
| Home-hosted, app remote from the home | Home endpoint + an SSH loopback forward (not approved) or the deferred engine proxy | Yes, but the app cannot reach the loopback engine | **No**; do not hold an unusable lease |
| Node-hosted on this Mac (today's live Local chat) | `stackspirit agent orchestrator endpoint <NAME> --json` | **No**; attach refuses; no node-side command | **No**; stay read-only |
| Node-hosted on another node | Agent endpoint over a transport that is not part of this design | No | No |
| Bundled setup engine or engine-backed project fallback | App-owned `EngineSupervisor` | Not applicable; the app is the writer | No; `access` is already `owner` |

The co-located home case needed one transport prerequisite: `StackspiritEndpointResolver`
was agent-only and could not resolve a home-hosted record. Phase 1 (`ss-170`)
added the narrow home fallback — try the agent command first, and only when it
reports `not_found`/no local record run the home `stackspirit orchestrator endpoint
<NAME> --json` with the same bounded, secret-free environment. It accepts the
document only when `location` is `home`, `url`/`auth` are live loopback values,
and the reported native session id is present. A home document with `location:
"node"` is metadata-only (URL and auth null) and must never become a chat
transport.

The fallback probe is covered by the hermetic fake CLI; it has not been run on a
real machine that lacks a local home. If the real command would initialize or
mutate a home directory, require an explicit local-home configuration instead;
opening a chat must not create a home database as a side effect.

Do not build an SSH attach in this design. Running `stackspirit orchestrator attach`
over SSH to the home would hold a lease that the app cannot use without the
deferred proxy or forward, and it would create a long-lived SSH control channel
the owner has not approved. If a later Server transport lands, the same manager
can use it behind a new endpoint source; that is a separate decision.

### 2.4 The app's attach child

The child is owned by `spirit-core`, never by the renderer, and is spawned with
argv only (no shell):

```text
stackspirit --json orchestrator attach <NAME> --holder stackspirit [--label <LABEL>] [--takeover]
```

The process contract:

| Aspect | Rule |
|---|---|
| Binary | The same local StackSpirit resolver as the endpoint read (`resolve_local_engine_binary`/the app's configured local StackSpirit path). Never a renderer-supplied path and never a different binary per action. |
| Environment | The same minimal allow-list as the endpoint resolver: `PATH` plus the StackSpirit home/agent variables the command needs. No provider keys, `OPENCODE_AUTH_CONTENT`, tokens or `.env` values. |
| stdin | Piped and **held open**. Never written to. EOF is the release signal. |
| stdout | Piped. Read **one complete JSON document** (StackSpirit pretty-prints `--json`), up to 64 KiB, with the attach timeout; parse exactly one value and ignore trailing whitespace. Do not read until EOF: the child keeps stdout open while it waits on stdin. The grant is never logged. |
| Failure output | For a runtime failure after argv parses, a failed `--json` run prints an `{"error": {…}}` document on stdout and exits nonzero; an unknown command or usage error is stderr plus exit 2. Read only the exit class and `error.kind` to classify; never render `message` or `hint` verbatim (they can contain a path or host). A `conflict` maps to `chat_takeover_conflict`; an unknown/missing command maps to `chat_takeover_unsupported`; everything else maps to `chat_takeover_failed` or `chat_takeover_unavailable`. |
| stderr | Piped to a bounded, redacted buffer (200 lines, 1,000 characters). The hold/release notices are safe; raw failures are mapped to typed errors and never shown verbatim. |
| Child lifetime | Exactly the attach. No `--detach`, no keeper, no second process. |
| Release | Drop stdin → wait up to 3 s → SIGKILL → wait up to 1 s. The child's `AttachGuard`/`LeaseGuard` drop also releases the row. The in-flight `Drop` path waits up to 5 s before forcing, then reaps in the background. |
| Unexpected exit | Clear the writer state, mark the view `lost`, and do not auto-retry. The lease may remain until the 60 s stale window. |
| Timeouts | Probe 3 s; attach a hard 15 s (`ATTACH_TIMEOUT`, which already covers StackSpirit's own drain of a running turn); release 3 s; lease watch 5 s per check. The Tauri attach/ensure command adds a 15 s per-step bound (`chat_takeover_failed`: "the takeover did not answer within 15 seconds", hint: nothing changed, check that the local agent is running, then try Take over again). |
| Concurrency | One `WriterLease` per app process per `ChatSessionId`, behind an async mutex. A second `take_over` returns the in-flight state or the same held view; it never spawns a second child. |

The parent parses the grant into a core-only `ValidatedGrant` and then **does not
keep the token**: the child is the holder and needs it for heartbeats/release.
The raw grant buffer and the parsed token are dropped/zeroized immediately. If a
review asks for a parent-side copy, it must be `Zeroizing<String>` with no
`Debug`, `Serialize` or `Clone` leak; the first implementation does not need one.

Use a dedicated spawn/parse path for attach. Do not route it through a generic
StackSpirit command runner that captures stdout for logs, errors or diagnostics; the
grant line is the one command output that must never enter a shared buffer.

StackSpirit chooses **one writer surface per app process per chat session** for
the first release, not one per window. StackSpirit's design leaves window granularity
open (its Q9); a second StackSpirit window shares the process writer or is
read-only, and a second app process must take over explicitly. This avoids two
`DesktopUi` surfaces fighting over one session inside one app.

### 2.5 The lease watcher

The attach child cannot tell the app that another surface replaced the lease.
The app must poll the authoritative endpoint document:

```text
stackspirit [--home <HOME>] --json orchestrator endpoint <NAME> --surface <SURFACE_ID>
```

The rules:

1. Run every 15 s while the session is attached and the writer state is `held`.
   Also run immediately on window focus, app resume from sleep, before every
   `send`, and after an engine reconnect.
2. `access == "owner"` means this surface is still the live owner. Anything else
   (`read_only`, a missing owner, a different surface) is **terminal for this
   grant**: release the child, set `lost`, disable the composer, and keep the
   session readable.
3. A transient command/transport failure is retried once after 2 s. Two
   consecutive failures are also terminal; the app must not keep a writer state
   it cannot verify.
4. If the orchestrator is stopped or the endpoint disappears, release the child
   and mark the state unavailable. Do not keep a lease on a stopped host.
5. If the check finds the lease stale but still ours (for example after a long
   sleep), the same rule applies: release and require an explicit new takeover.
   A reissue is a new attach with a new token; never extend the old grant.

Polling is not enforcement. It makes **this app** stop writing when it no longer
owns the session. A direct-engine writer that never reads the endpoint can keep
writing until the deferred proxy lands.

### 2.6 Lifecycle

| Event | What happens |
|---|---|
| Chat view opens | Resolve the endpoint and probe takeover eligibility. Do not attach automatically. |
| Owner confirms Take over | Spawn the child, wait for the grant, validate it, switch the chat endpoint if needed, re-read the log, set `held`, enable the composer. |
| Chat view closes / user switches session | Release the lease (drop stdin, wait), then clear the writer state. The session stays attached for read-only use only if another view still shows it. |
| Window closes | Same as the chat view closing. If another window shows the same session, it becomes read-only and may explicitly take over later. |
| App quits | Release every writer child in `AppState` shutdown, wait up to 3 s total, then force. Tauri's exit hook and the manager `Drop` both do this. |
| App crashes / is force-quit | The OS closes the stdin pipe; the child reads EOF and releases. If the child is killed too, the lease goes stale within 60 s. No keeper is left behind. |
| Sleep | Timers and heartbeats freeze. On resume/focus the watcher runs before the next send. A lease that went stale is treated as lost and requires an explicit new takeover. |
| Engine restart / new port | Re-resolve the home endpoint with the surface id; if still owner, update the loopback URL/auth and re-establish the SSE pump; if not, go read-only. The lease belongs to the session, not the port. |
| Home restart / DB unavailable | The watcher fails; two consecutive failures release the child and show read-only. The lease row persists and ages naturally. |
| Another surface takes over | The watcher sees `read_only`; release the child, mark `lost`, disable the composer, and show the new owner. A running turn may have been drained/interrupted; do not claim it was stopped. |
| Duplicate Take over (same app) | The mutex returns the in-flight/held state; no second child, no second surface. |
| Duplicate Take over (second app) | StackSpirit's `--takeover` replaces the lease; the first app's watcher flips it read-only on its next check. The second app is the new writer. |
| Release while a turn is running | Release is not Stop. The lease is freed; the turn may continue on the engine. Copy must say so. Use Stop first to abort the turn. |

The manager's `Drop` is a safety net, not the primary path. It must not block the
async runtime; use a blocking reaper or `spawn_blocking`.

The 3 s release budget applies to a child that is already `Held`. A child still in
`Attaching` may be inside StackSpirit's short drain of a running turn and has not reached the stdin
read yet. Close stdin, wait up to 6 s for the grant/release, then force. Closing
stdout or exiting the app feeds the child an EPIPE, and its guard drop still
releases; a forced kill during the drain can leave the new lease recorded until
the 60 s stale window, so say that rather than promising a clean release.

### 2.7 Writer state machine

The core state for one chat session:

```text
Unavailable { reason } --probe--> Available
Available --take_over--> Attaching --grant--> Held
Attaching --conflict or retryable failure--> Available (the action stays)
Attaching --permanent failure--> Unavailable { reason }
Held --release--> Releasing --> Unavailable
Held --watch/child exit--> Lost { reason } --probe--> Available
```

Safe reasons (never raw StackSpirit text):

```text
node_hosted
stackspirit_too_old
not_home
orchestrator_stopped
attach_refused
attach_failed
lease_lost
session_mismatch
```

`Available` means the probe found a co-located home-hosted orchestrator, a live
loopback endpoint, a matching native session and an installed `attach` command.
It does not mean a lease is held. A conflict or a retryable attach failure returns
to `Available` with a one-time error, so the owner can confirm again; a permanent
failure (unsupported, node-hosted, not home, stopped) is `Unavailable` with a
reason. `Held` means this app has a validated grant and a live child. `Lost` means
the app no longer trusts the grant; the old token is discarded and a new takeover
is a new token.

### 2.8 Core and bridge surface (shipped)

`ChatSessionView` remains the only session view and now carries one optional,
display-safe `writer` field:

```ts
export type ChatWriterState =
  | "unavailable"
  | "available"
  | "attaching"
  | "held"
  | "releasing"
  | "lost";

export type ChatWriterReason =
  | "node_hosted"
  | "stackspirit_too_old"
  | "not_home"
  | "orchestrator_stopped"
  | "attach_refused"
  | "attach_failed"
  | "lease_lost"
  | "session_mismatch";

export interface ChatWriterView {
  state: ChatWriterState;
  can_take_over: boolean;
  can_release: boolean;
  reason?: ChatWriterReason;
}
```

- `writer` is optional on the wire. An older bridge omits it; the UI keeps the
  exact read-only behavior it has today.
- `ownership` continues to say **who** holds the session. `writer` says whether
  **this app** holds it. The UI needs both; `access` alone is not enough after a
  restart or a stale endpoint read.
- The view carries no surface id, token, epoch, lease timestamp, URL, port,
  native session id or command line.
- Do not widen `ChatOwnershipView` to carry a surface id or epoch. Keep those in
  the core-only grant/watch state; the display view stays the safe subset it is
  today.

Bridge methods are both optional so the Web and older bridges keep compiling:

```ts
takeOver?(session: SessionId, takeover?: boolean): Promise<ChatSessionView>;
releaseWriter?(session: SessionId): Promise<ChatSessionView>;
```

`takeover` is the owner's explicit confirmation that a live holder may be
replaced; absent or `false` attaches only a free or stale lease.

Tauri commands, registered in `apps/spirit-desktop/src-tauri/src/lib.rs`:

```text
chat_take_over(session, takeover?)   -> ChatSessionView
chat_release_writer(session)         -> ChatSessionView
```

The renderer sends only the `SessionId` and that confirmation; core resolves the
orchestrator, holder, label, home and grant. The commands reject `setup` and
engine-backed project sessions (the app is already the writer) and any
server-gated session. `AppState` tracks sessions whose writer this process may
hold so the window-close and exit hooks can release them.

Typed errors, all safe to show through the existing error card:

| Code | When |
|---|---|
| `chat_takeover_unsupported` | The installed StackSpirit has no `orchestrator attach` command. |
| `chat_takeover_unavailable` | Node-hosted, not co-located, orchestrator stopped, no live endpoint, or StackSpirit refused the attach. |
| `chat_takeover_conflict` | A live owner appeared between the probe and the attach and `--takeover` was not confirmed. |
| `chat_takeover_failed` | Spawn, grant parse, validation or timeout failed. |
| `chat_writer_lost` | The lease was replaced or disappeared while held. |
| `chat_read_only` | A send was attempted while this app does not hold the writer lease. |
| `chat_not_mirrored` | The grant named another StackSpirit session or native OpenCode session. |
| `harness_not_wired` | The chat is app-owned (`setup` or an engine-backed project) and has no StackSpirit writer harness. |
| `chat_gated` | The command adapter saw a non-local or server-gated session. |

## 3. Token handling

There are two different secrets in play. They must never be conflated.

| Secret | Where it lives | Exposure |
|---|---|---|
| Lease token (`OrchestratorAttach.token`) | The attach child's memory; a one-time grant on stdout | Parsed by core, then zeroized/dropped. Never written to disk, never sent to the engine, never in a view, log, error, event, snapshot, crash report or renderer message. |
| Engine Basic credential (`OrchestratorEndpoint.auth`) | Core-only `LoopbackAuth`/`ChatEndpoint`, zeroized on drop | Used only as the HTTP `Authorization` header to the loopback engine. Never renderer, log or error. The attach grant carries the same kind of value; it replaces the endpoint auth only after validation. |

Rules:

1. **One-time grant, one holder.** The child prints the grant once. Core reads a
   bounded JSON document (it is pretty-printed, not one line), parses it, and
   immediately drops and zeroizes the raw buffer and the token. The child keeps
   the only live copy and uses it for heartbeats and release. The parent never
   needs the token after the spawn. Core-owned memory includes the attach child
   the app spawns; the token never leaves the app's core-owned processes.
2. **No token at rest.** It is not in `chat/sessions.json`, settings, a snapshot,
   the app-data tree, a temp file, argv or the environment. The grant is not
   written to a file.
3. **No token in observability.** No `Debug`, `Serialize`, `Clone` leak, log
   line, error string, panic message, Tauri event or DOM node. The inner grant
   type gets a custom `Debug` that prints `"[redacted]"`; the public view has no
   field for it.
4. **No token in the engine request.** The lease token is StackSpirit's, not OpenCode's.
   Sending it as a bearer/Basic credential would be wrong and would leak it to the
   engine. Only the endpoint `auth` goes on HTTP requests.
5. **Reissue is a new token.** Release, crash, sleep past the stale window or a
   second takeover end the old grant. The next takeover runs `attach` again and
   gets a new surface id and token. Never cache or reuse the old token, never
   "reconnect" the old child after it exited. An engine restart may keep the same
   grant when the watcher still verifies this surface as the live owner; that is
   not a reissue.
6. **Parse failure discards the buffer.** If the grant is not one valid JSON
   object with the required fields, close stdin, reap the child, return
   `chat_takeover_failed`, and never echo the raw stdout/stderr.
7. **Validation before use.** Check the owner session id, surface id shape,
   endpoint `access == owner`, loopback URL, present auth, and native session id.
   A mismatch releases immediately and never writes.
8. **Surface id is identity, not a secret.** It stays core-only because it is
   not display data, but it is not a credential. It is used for the lease watch
   and endpoint re-resolution, never rendered.
9. **Expiry is not a countdown.** `expires_at` is when the lease would go stale;
   the child's heartbeat is what keeps it alive. Do not show a timer or imply the
   user must act before it.

## 4. UX flow

### 4.1 When Take over appears

The action is available only when all of these hold:

| Condition | Why |
|---|---|
| `session` is `global` or `project:<name>` | `setup` is app-owned; takeover is not a concept. |
| The session is not `engine_backed` | The project fallback runs on the bundled engine; the app is the writer. |
| The endpoint is a StackSpirit local orchestrator, not the bundled engine or a server-gated transport | There is no lease to take on the bundled engine, and Server chat is out of scope. |
| The chat is attached and has a native session id | Takeover never creates or guesses a native session. |
| `writer.state === "available"`, or the host capability says the click can ensure it | The probe found a co-located home-hosted orchestrator and the `attach` command, or the only gap is a stopped local agent or an unpaired Mac that the explicit click can fix (below). |
| `writer.state` is not `attaching`/`releasing` | No duplicate action while a transition is in flight. |

The action is **absent** when the writer state is unavailable and the click cannot
ensure it. The read-only notice stays, with one extra safe reason line and no dead
button. This is the honest fallback for a node-hosted session (`node_hosted`), an
older StackSpirit (`stackspirit_too_old`), or a stopped orchestrator.

**One-click ensure (`ss-212`).** The action may also be offered when the local
agent is stopped or this Mac is unpaired, provided the host capability
(`sessions.takeoverCapability`, read once per session load, side-effect free)
says the click can ensure it. The explicit click runs `sessions.ensureTakeover`
first: it starts a stopped local agent and pairs an unpaired Mac (the pairing code
is issued and redeemed host-side and never reaches the renderer), then attaches.
The label is "Pair this Mac" while unpaired and "Take over" otherwise. The
no-auto-attach rule is unchanged: opening, focusing or reconnecting never
attaches, starts or pairs; the click is the consent.

If `access` says `"owner"` but `writer.state !== "held"` (a stale endpoint, a
restart, or a takeover from another app), the UI still treats the session as
read-only and offers Take over. The lease, not the string, is the authority. If
`writer.state === "held"`, show Release instead of Take over.

### 4.2 The confirmation

The user action is a single, explicit confirmation. It names the current holder
and the consequence:

```text
Take over this session?

<Holder> is writing in this session. (<Activity>)
Taking over makes the other app read-only. A running turn may be interrupted
after a few seconds. A window that connects to the orchestrator directly may
keep working until it notices.

[ Cancel ]  [ Take over ]
```

Rules:

- Build the holder name from `ownership.label`, then `holder`, then the human
  kind (`OpenCode`, `Claude Code`, `CLI`, `StackSpirit`, `Agent`). Append the node
  only when it adds information; never show a surface id, session id or epoch.
- Confirmation is required when **either** the local lease is live **or** the fleet
  snapshot reports a foreign owner (for example OpenCode on another machine), even
  when no local ownership view exists yet. The dialog names that owner (its label,
  or "another app" when none) and `requestTakeOver` passes `takeover=true` on
  confirm. A free or stale session attaches without the dialog and without the flag.
  This is still cooperative: a raw OpenCode/HTTP writer is not fenced or stopped by
  the lease, so the copy must not say it is disconnected or stopped.
- If no owner is reported, say "No one is writing in this session." and keep the
  same primary action. This is an attach, not a replacement, but the user
  intent is the same.
- If `ownership.state` is `stale`/`expired`, say the previous writer left and this
  will replace a stale lease. Attach without `--takeover`; a live owner is the
  only case that needs the flag.
- If `ownership.activity === "running"`, add: "A turn is running. It may be
  interrupted after a few seconds." The existing fleet banner uses a two-step
  confirmation for `running`; the chat flow uses one dialog that states it
  explicitly. Do not claim the turn is definitely stopped: a direct-engine turn
  may continue.
- The dialog is the last point where the user can cancel. Once the attach child
  is spawned, the command is bounded and the UI shows `Attaching`; do not offer a
  Cancel that kills a child mid-takeover and leaves a recorded lease.
- The primary button is not focused by default; focus Cancel. Escape cancels.
  The dialog uses `role="alertdialog"`, `aria-labelledby`, `aria-describedby`
  and a focus trap. The result is announced politely.
- Do not use the word "fence" in the UI. It is not true for a direct-engine
  writer until the proxy lands. "Makes the other app read-only" is.

### 4.3 Resulting state

| State | Header chip | Composer | Notice |
|---|---|---|---|
| `held` | `StackSpirit · <NODE>` (or `StackSpirit`) with a "you are writing" title | Enabled | A one-time calm notice: "You are writing here. Close this chat or release the session to let another app write." |
| `available`, other owner | The owner's chip | Disabled | The existing read-only notice plus a Take over action in the header/ownership area. |
| `available`, no owner | A calm "No writer" chip | Disabled | "No one is writing in this session." plus Take over. |
| `attaching` | "Taking over…" with a spinner | Disabled | "Taking over the session…" |
| `releasing` | The previous chip, disabled | Disabled | "Releasing the session…" |
| `lost` | The new owner's chip, if reported | Disabled | "Another writer took this session over. This window is read-only." The previous turn, if any, may have been stopped. |
| `unavailable` | The owner's chip if reported | Disabled | The existing read-only notice plus the safe reason line from §4.1. |

The chip stays in the header. The Take over control is a compact button next to
the chip or in the ownership row; it is **not** inside the calm read-only notice,
so the existing notice copy and its "no action" contract stay intact. The action
is reachable by keyboard and has an accessible name.

After a successful takeover:

- The read-only notice disappears; the composer becomes usable only when the
  existing `state === "ready"` and no model gate applies.
- The model picker remains locked for an orchestrator session, as today.
- If the previous owner was `running`, show a non-blocking note: "The previous
  turn may have been interrupted." Do not show a fake completion or a fake error.
- The chat log is re-read from `GET /session/{id}/message` before the first send,
  because the endpoint may have changed and a drained turn may have written a
  final message. The StackSpirit takeover note lives in the StackSpirit session log, not the
  OpenCode message log.

### 4.4 What the previous writer sees

| Previous writer | What it sees |
|---|---|
| Another StackSpirit window/process | Its lease watcher polls the endpoint, sees `read_only`, releases its child, disables the composer, and shows the new owner plus "Another surface took this session over." If it was streaming, it marks the turn `ownership_lost`, keeps the partial text and ignores a late response for that turn. |
| A paired StackSpirit agent surface (OpenCode/Claude Code/CLI through the gateway) | StackSpirit sends `LeaseRevoked`/`LeaseLost`; its ingest writer refuses further lines and receives the `ownership_conflict` stop notice. The app does not see these frames. |
| A `stackspirit chat` live guard | Its next ingest/heartbeat sees the token mismatch (`IngestAck::LeaseRevoked`) and the guard becomes read-only. |
| An OpenCode window or any raw HTTP client | **May keep writing.** The lease row changed, but the engine credential and HTTP connection did not. The proxy is deferred. The app must not claim it stopped this writer. |

The takeover note is appended to the StackSpirit session log. It is visible through
`stackspirit session tail`/`session show`; it is not automatically a chat message. The
app may show its own local notice, but it must not invent a log entry.

### 4.5 Releasing

The writer has an explicit **Release** action in the ownership area while
`writer.state === "held"`. It is not the same as Stop.

- Release drops stdin, waits for the child to exit, releases the StackSpirit lease and
  returns the view to `available`/read-only. The composer disables.
- If a turn is streaming, the turn keeps running on the engine. The confirmation
  for Release says: "The current turn keeps running on the orchestrator. Release
  this session?" with Release/Cancel. If no turn is streaming, release is a
  single click with no dialog.
- Closing the chat view, switching sessions, closing the window or quitting the
  app releases the writer. The app does not keep the lease while no chat is open.
- If the child exits unexpectedly, the app marks `lost` and does not
  automatically re-attach. The user can Take over again; that is a new grant.
- A release is best-effort on crash. The worst case is a stale lease that clears
  in 60 s; the UI must not promise an immediate release after a force-quit.

### 4.6 Copy and accessibility rules

- Use "Take over", "Release", "read-only", and the holder's name. Avoid "lease",
  "token", "surface", "epoch", "attach" and "proxy" in user-facing copy.
- A holder with no label uses the kind plus a node only when the node is not
  already in the label.
- The confirmation and the lost notice are polite live regions, not assertive
  alerts unless the lease was lost mid-turn.
- Axe/WCAG 2.2 AA in light and dark for the header action, dialog and notices.
- No URL, port, native id, surface id, token, epoch or path in the DOM, a
  tooltip, an aria-label or a test id.

### 4.7 What the UI must not do

- Do not reuse `OwnershipBanner` or `bridge.sessions.takeoverSession` for chat
  takeover. That is the one-shot `stackspirit session takeover` path and does not hold a
  lease. If both controls would be visible on a `global`/`project` chat, hide the
  fleet banner's action there or label it as a different operation; do not show
  two "Take over" buttons with different meanings.
- Do not enable the composer because `access === "owner"` alone. Require
  `writer.state === "held"` for a StackSpirit orchestrator session.
- Do not auto-retry a failed takeover. A conflict means someone else won; show
  the new holder and let the owner decide again.
- Do not auto-attach, start the local agent or pair on view open, focus or
  reconnect. The capability read is side-effect free; the owner's explicit click
  is the consent.
- Do not claim a raw OpenCode window or any direct-engine writer was stopped,
  fenced or made read-only. It was not, until the proxy lands.
- Do not show a Take over button on a node-hosted or older-StackSpirit session where
  StackSpirit cannot attach; show the reason and keep the composer disabled.

## 5. Failure modes

| Failure | Detection | What the user sees | Recovery |
|---|---|---|---|
| Attach refused: a live owner exists and no `--takeover` was confirmed | The child exits nonzero; StackSpirit's typed conflict names the holder | "Someone started writing while you were deciding." The new holder is named; no write. The action remains available. | Refresh the view, confirm again if the user still wants it. No retry loop. |
| Attach refused: StackSpirit has no `orchestrator attach` | Probe of the command fails; the child never spawns | `writer.state = unavailable`, reason `stackspirit_too_old`; read-only notice. | Upgrade StackSpirit to 0.5.1+; no fake. |
| Node-hosted orchestrator | The endpoint reports `location: "node"` or the agent endpoint is the only source | `writer.state = unavailable`, reason `node_hosted`; read-only notice explains StackSpirit 0.5.1 can only attach a home-hosted orchestrator. | Wait for a StackSpirit node-side attach (recommended) or use the co-located home deployment. Do **not** call `session takeover` as a workaround. |
| Unpaired Mac (`not_home`) that the click can ensure | `sessions.takeoverCapability` says the click can ensure it | The action reads "Pair this Mac"; the click runs `sessions.ensureTakeover`, which pairs once host-side (one-time code issued and redeemed there) and then acquires the lease. | Click once. No code, token or path is shown. |
| Local agent stopped that the click can ensure | `sessions.takeoverCapability` says the click can ensure it | The reason is shown with the same one-click action ("Take over"); the click starts the agent, then attaches. | Click once; nothing starts before the click. |
| App not on the StackSpirit home / remote home, and the click cannot ensure it | The home endpoint probe fails or returns no live loopback endpoint | `unavailable`, reason `not_home`; read-only, no action. | Run the app on the home; remote home chat is the deferred proxy/forward, not this design. |
| Orchestrator stopped | Endpoint `state` is stopped/degraded or `url`/`auth` are null | `unavailable`, reason `orchestrator_stopped`; offer the existing Resume action if available. A stopped *orchestrator* is not a stopped local agent: one-click ensure does not resume it. | Resume the orchestrator, refresh, then Take over. `ss-213` only makes Resume re-home a stale stopped node card; see [`docs/RELEASE-D6.md`](RELEASE-D6.md) ("Resume and stale node cards"). |
| Node unreachable (another node) | The agent endpoint command fails | A typed `chat_not_configured`/`chat_gated` from the existing transport; no takeover control. | Restore the node/agent; this design does not add a remote transport. |
| Attach timeout / hung child | 15 s without a grant (attach budget; the Tauri step bound is also 15 s) | `chat_takeover_failed` with actionable copy (nothing changed; check the local agent, then try again); the child is reaped best-effort. | Retry once. If StackSpirit recorded a lease, it clears within 60 s; say so, do not promise immediate freedom. |
| Child exits before/after the grant | Wait task observes the exit | `lost` if a grant was held; `failed` if not. The composer disables. | Take over again; a new grant/token. |
| Lease revoked mid-turn | 15 s watcher, focus, resume or pre-send check sees `read_only` | `lost`; the current turn is marked "may have been stopped"; the new owner is named. | Stay read-only; the new writer controls the session. Do not abort the new owner's turn. |
| Another window takes over while idle | Same watcher | `lost`; read-only notice. | Explicitly take over again if desired. |
| App quits while holding | Shutdown releases each child; `Drop` is a safety net | No UI. | Next launch sees no owner or a stale row; a new attach is explicit. |
| App crashes / force-quit | OS closes stdin; child releases; worst case 60 s stale | On next launch: maybe a stale StackSpirit owner. | The stale row can be replaced without `--takeover`; if it still looks live, confirm a takeover. Never reuse the old token. |
| Sleep past the stale window | Resume/focus watcher | `lost`; read-only. | Take over again; the new grant is a new token. |
| Engine restart / new port | Endpoint re-resolve after SSE reconnect | A short connecting state; no fake error. | If still owner, update the endpoint and resume; otherwise read-only. |
| Home restart / DB busy | Two consecutive watcher failures | `lost`; read-only. | Reconnect; take over again when the home is healthy. |
| Duplicate Take over (same app) | Mutex/state machine | `attaching` or the held view; no second child. | Nothing; the first operation finishes. |
| Duplicate Take over (second app) | The second attach with `--takeover` succeeds; the first watcher sees it | First app: `lost`; second app: `held`. | The first app stays read-only; the second is the writer. |
| A direct-engine writer keeps writing | The app cannot detect it through the lease | The app still shows itself as owner; the other window may also write. | This is the known cooperative limit. The proxy is the fix; do not claim otherwise. |
| Session id mismatch between the grant and the chat | Grant validation | `chat_takeover_failed` or `chat_not_mirrored`; no write. | Release; re-resolve the orchestrator and native session; do not attach another log. |
| Stale owner row from a dead StackSpirit | `ownership.state` is stale, or attach without `--takeover` replaces it | "The previous writer left; this will replace a stale lease." | Attach without `--takeover` (or with it if the row still looks live); a new token. |
| Older bridge / StackSpirit without the fields | `writer` absent, `access` absent | Today's exact behavior: no chip action, composer as before. | Upgrade; no fake. |
| Token leak attempt | A test plants a canary in the fake grant | The test fails if the canary appears in a view, log, error, event, file or DOM. | Fix the leak; never ship. |

The honest read-only fallback is the same in every unavailable case: keep the
session readable, show the owner if StackSpirit reports one, disable the composer, and
say why takeover is not available. No fallback ever sets `access` to owner or
fabricates a writer.

## 6. Phased delivery

All four phases have shipped as separate jobs. The scopes below are what shipped;
the owner-run checklist in §7.5 is still the gate for calling a live takeover
verified.

| Phase | Status | Scope | One-line acceptance | Main files/tests |
|---|---|---|---|---|
| **1** | Shipped (`ss-170`) | Core attach manager, capability probe, home endpoint fallback, fake CLI | "A fake `stackspirit` child prints one grant and holds stdin; the manager reports `held` with a redacted view, rejects duplicate attach, releases on drop, and no fake token appears in any Debug, view, log, error or file." | `writer.rs`, `endpoint.rs`, `local.rs`, `model.rs`; `chat_writer.rs`, `fixtures/fake-stackspirit/` |
| **2** | Shipped (`ss-171`) | Tauri commands + bridge + wire | "`chat_take_over`/`chat_release_writer` return a safe `ChatSessionView` and never a token, surface id or endpoint; the bridge methods are optional and Mock/Web behavior is explicit." | `commands/chat.rs`, `state.rs`, `lib.rs`; `TauriBridge.ts`, `SpiritBridge.ts`, `wire.ts`, `MockBridge.ts`; `chatWriterBridge.test.tsx` |
| **3** | Shipped (`ss-173`) | UI action, confirmation, chip/state, read-only fallback | "On a supported co-located home-hosted session a read-only window shows Take over, the dialog names the holder, a successful attach enables the composer and shows the writer chip; on a node-hosted or older StackSpirit session the action is absent with the honest reason." | `ChatView.tsx`, `theme.css`; `chatTakeover.test.tsx`, `next-shell.spec.ts` |
| **4** | Shipped (`ss-174`) | Release, quit, sleep, reconnect, previous-writer loss | "Closing the chat/window, quitting, sleeping past the stale window or losing the lease releases or reaps the child, flips the view read-only within one watch interval, and never claims a turn was stopped." | `writer.rs`, `local.rs`, `state.rs`, `lib.rs`, `ChatView.tsx`; `chat_writer_lifecycle.rs`, `chat-takeover.spec.ts` |

### Phase 1 — core attach manager with a fake CLI (shipped, `ss-170`)

Shipped in `ss-170` (`b0cd212`). The manager, probe, home fallback and fenced
send are in core; the fake CLI is the only process in its tests. Two actual values
matter against the earlier design: the release path drops stdin, waits up to 3 s,
sends SIGKILL and waits up to 1 s (there is no SIGTERM step), and the in-flight
`Drop` path waits up to 5 s before forcing. A release while the child is still
waiting for its grant uses a 6 s budget.

Shipped scope:

- `ChatWriter`/`WriterLease` state machine with `probe`, `take_over`, `release`,
  `watcher` and `Drop`.
- The exact attach child contract from §2.4: argv-only spawn, held stdin, bounded
  stdout/stderr, grant validation, token drop, graceful release, typed errors.
- The capability probe: `stackspirit orchestrator attach` command presence, co-located
  home endpoint, live loopback `url`/`auth`, matching native session, matching
  StackSpirit session id. The probe does not spawn an attach.
- The narrow home endpoint fallback in `endpoint.rs`: agent command first, home
  `stackspirit orchestrator endpoint` only when the agent has no local record; accept
  `location: home` with loopback URL/auth and a native id. Reject `location: node`
  metadata as a transport.
- The core `send_turn` rule: a StackSpirit orchestrator session may send only when
  `writer.state === "held"` and `access === "owner"`. Setup and engine-backed
  sessions keep their app-owned path. This closed the pre-writer bypass.
- The `ChatWriterView` field on `ChatSessionView` with only the safe state/reason
  booleans.
- A hermetic fake `stackspirit` child and the state-machine/token tests in §7.

Main files/tests:

```text
crates/spirit-core/src/engine/chat/writer.rs              (new)
crates/spirit-core/src/engine/chat/mod.rs
crates/spirit-core/src/engine/chat/model.rs               (safe view only)
crates/spirit-core/src/engine/chat/endpoint.rs            (home fallback + probe)
crates/spirit-core/src/engine/chat/local.rs               (send gate + wiring)
crates/spirit-core/tests/chat_writer.rs                   (new)
crates/spirit-core/tests/fixtures/fake-stackspirit/              (new)
```

Phase 1 did not add a Tauri command or a UI control. The fake CLI is still the
only process; no test touches a real home, keychain, network or engine.

### Phase 2 — Tauri command + bridge (shipped, `ss-171`)

Shipped in `ss-171` (`ba4b2c8`, with follow-ups `b6a55c1`, `aa393a6`,
`a56e612`). The commands are registered in `lib.rs`; `AppState` tracks held
writers so the exit hook can release them. The bridge methods are optional; the
Mock returns a typed preview gate and the Web bridge omits both.

Shipped scope:

- `chat_take_over` and `chat_release_writer` in
  `apps/spirit-desktop/src-tauri/src/commands/chat.rs`, behind the existing
  `AppState` chat service. Validate the session, reject setup/engine-backed and
  server-gated sessions, and return only `ChatSessionView`.
- `SpiritBridge.chat.takeOver?`/`releaseWriter?`, `TauriBridge` wiring, wire types
  for `ChatWriterView`, and `MockBridge` behavior. The Mock returns a typed
  `preview_unavailable`; it does not claim a real lease. The Web bridge omits the
  methods.
- Tests asserting that the serialized command result contains no token, surface
  id, URL, port, native id, epoch or path.

Main files/tests:

```text
apps/spirit-desktop/src-tauri/src/commands/chat.rs
apps/spirit-desktop/src-tauri/src/state.rs                  (shutdown hook)
apps/spirit-desktop/src-tauri/src/lib.rs                    (registration)
apps/spirit-desktop/src/bridge/TauriBridge.ts
packages/spirit-ui/src/bridge/SpiritBridge.ts
packages/spirit-ui/src/bridge/wire.ts
packages/spirit-ui/src/bridge/MockBridge.ts
packages/spirit-ui/src/test/next/chatWriterBridge.test.tsx  (new)
```

### Phase 3 — UI action (shipped, `ss-173`)

Shipped in `ss-173` (`4c4f741`, with copy follow-up `a91bc53`). The action
appears only for an attached non-setup session with `writer.state === "available"`
and `can_take_over`; an unavailable session shows the safe reason and no action.
*Follow-up (`ss-212`):* the action may also be offered when the local agent is
stopped or this Mac is unpaired and the host capability says the click can ensure
it; see §4.1. The no-auto-attach rule is unchanged.
The confirmation names the holder and activity, warns that a running turn may be
interrupted, and never claims a direct-engine writer was stopped. A held writer
shows Release; `lost` and unavailable stay read-only.

Shipped scope:

- The header/ownership action, the confirmation dialog, the writer chip/state,
  the release action and the safe reason copy from §4.
- The existing read-only notice stays unchanged and action-free; the Take over
  button is separate. The fleet `OwnershipBanner` action is not reused; when the
  chat action or a held writer is visible, the banner hides its own action.
- Accessibility and copy tests: holder naming, running extra line, keyboard focus,
  Escape, light/dark axe, no token/surface id in the DOM.
- The action is absent when `writer.state` is unavailable. A node-hosted session
  shows the reason and remains read-only; no button always fails.

Main files/tests:

```text
packages/spirit-ui/src/next/ChatView.tsx
packages/spirit-ui/src/next/theme.css                        (ownership action only)
packages/spirit-ui/src/test/next/chatTakeover.test.tsx       (new)
apps/spirit-desktop/e2e/next-shell.spec.ts                   (writer flow, mock-safe)
```

### Phase 4 — release, quit and reconnection (shipped, `ss-174`)

Shipped in `ss-174` (`226056e`, with test follow-up `694f12a`). The watcher polls
every 15 s (the design value held); focus, resume and pre-send checks run
immediately, and two consecutive verification failures are terminal. Window close
and exit use the 3 s bounded shutdown hook; chat close/switch and view unmount
release through the bridge. An engine restart re-resolves the same surface without
a new attach; a lost lease fences the running turn, drops late responses and
backfills from the home log. The §7.5 owner-run checklist remains unrun.

Shipped scope:

- App/window/chat lifecycle release: close chat, switch session, close window,
  quit, `RunEvent::ExitRequested`, and the manager `Drop` safety net.
- The lease watcher running on a 15 s interval plus focus/resume/pre-send checks;
  a terminal non-owner result releases the child and flips the view.
- Previous-writer detection: `lost`, read-only notice, turn fencing, late-response
  ignore, log backfill.
- Engine restart/endpoint re-resolution and sleep/wake tests.
- The owner-run checklist in §7.5, still unrun.

Main files/tests:

```text
crates/spirit-core/src/engine/chat/writer.rs               (watch/lifecycle)
crates/spirit-core/src/engine/chat/local.rs                (fenced turn)
apps/spirit-desktop/src-tauri/src/state.rs                 (exit hook)
apps/spirit-desktop/src-tauri/src/lib.rs                   (window events)
packages/spirit-ui/src/next/ChatView.tsx                   (unmount release only)
crates/spirit-core/tests/chat_writer_lifecycle.rs          (new)
apps/spirit-desktop/e2e/chat-takeover.spec.ts              (new, fake bridge)
```

## 7. Test strategy

### 7.1 The hermetic fake `stackspirit`

`crates/spirit-core/tests/fixtures/fake-stackspirit/` holds one small executable (or a
shell/Rust helper) that is invoked through a temp `PATH`. It must never call the
real `stackspirit`, the network, `~/.stackspirit`, `~/.stackspirit-agent`, the keychain or an engine.

Modes, selected by an environment variable or argv:

| Mode | Behavior |
|---|---|
| `attach-grant` | Print a valid, pretty-printed grant with a canary token and a loopback URL/auth; write a "holding" stderr line; read stdin until EOF; write a release marker; exit 0. |
| `attach-conflict` | Exit nonzero with a StackSpirit-shaped conflict naming the holder; no lease. |
| `attach-node` | Exit nonzero with the home-only refusal. |
| `attach-hang` | Print nothing, sleep past the test timeout. |
| `attach-crash` | Print a grant, then exit 1 without waiting for stdin. |
| `endpoint-owner` | Print a home endpoint with `access: "owner"` and the current surface. |
| `endpoint-other` | Flip the state file to another holder; print `read_only`. |
| `endpoint-node` | Print the agent-shaped node document (`owner: null`, `access: read_only`). |
| `endpoint-stopped` | Print a stopped document with null URL/auth. |
| `attach-old` | No `attach` subcommand; print an unknown-command error. |

The fake records every argv, stdin state and release marker under a temp dir so
tests can assert:

- `--takeover` is present only when the user confirmed a live owner;
- no `--node` or shell is used;
- only one attach child is spawned per session;
- stdin stays open while held and closes on release;
- the canary token never appears in any captured file.

### 7.2 Token-leak assertions

Every writer test uses a canary like `fake-lease-canary-<random>` in the grant.
Assert it is absent from:

- `Debug` of the grant, manager, session record and errors;
- `serde_json::to_string` of `ChatSessionView`, `ChatWriterView` and every event;
- the log buffer and any test logger output;
- every file under the temp app-data/home dir;
- the Tauri command result bytes and the Mock/UI DOM;
- a panic message (where the test can capture one).

The engine Basic credential gets the same treatment. A test that only checks the
view is not enough: the token path includes stdout parsing, error mapping, the
manager struct and the bridge.

### 7.3 State-machine and lifecycle tests

At minimum:

- probe: available for a co-located home-hosted document; `node_hosted` for an
  agent document; `stackspirit_too_old` for a missing command; `orchestrator_stopped`
  and `not_home` for the matching documents;
- `take_over`: free attach without `--takeover`; live owner after confirmation
  with `--takeover`; duplicate call returns the held view and spawns once;
- grant validation: wrong owner session, wrong native session, non-loopback URL,
  missing auth, `access != owner` all release and fail;
- release: stdin closed, child exits, state available, no token file;
- unexpected child exit: state lost, composer gate, no auto-retry;
- watcher: still owner keeps held; another owner flips lost and reaps the child;
  one transient error retries, two fail; focus/pre-send check runs;
- send gate: setup/engine-backed still send; a read-only orchestrator rejects
  with `chat_read_only`; a held orchestrator sends;
- sleep/reissue: a stale lease flips lost, a second attach gets a new surface id
  and a new token, the old token is not reused;
- session mismatch: attach releases and returns `chat_not_mirrored`;
- app drop/shutdown: the child sees EOF, the release marker is written, no
  process remains.

### 7.4 Desktop, bridge and UI tests

- Serialize the command result and the event payloads; assert no token, surface
  id, URL, port, native id, epoch or path.
- MockBridge: `takeOver` returns the preview/typed gate; it never fabricates a
  lease. Web bridge has no method.
- Capability/ensure: `takeoverCapability` is read once per session load and has no
  side effect (no attach, start or pair on open/focus/reconnect); `ensureTakeover`
  runs only on the click, starts a stopped local agent and pairs an unpaired Mac
  before attaching; the button reads "Pair this Mac" when unpaired and "Take over"
  otherwise; `node_hosted` and `stackspirit_too_old` still show no action; no pairing
  code, token, URL, port, native id or path appears in results, events, logs or DOM.
- Confirmation: with a live local lease, or with only a fleet-reported foreign owner
  (OpenCode on another machine), `requestTakeOver` opens the replace dialog naming
  that owner and confirm passes `takeover=true`; with no live holder it attaches
  directly. Covered by `chatTakeover.test.tsx` (automated only).
- UI: Take over absent when unavailable; present when available; dialog names the
  holder; running extra line; confirm calls the bridge once; success chip and
  composer; failure shows the safe reason; Release; lost mid-turn; node-hosted
  reason; axe light/dark; keyboard Escape/focus.
- Existing ownership tests (`chatOwnership.test.tsx`) stay green: an older bridge
  with no `writer` keeps the current chip/notice behavior.

### 7.5 Real StackSpirit checks (owner-run)

These cannot run in CI and must not use a paid model automatically. They need a
co-located StackSpirit home with a live home-hosted opencode orchestrator and a second
writer surface (a second StackSpirit window, `stackspirit chat`, or a paired agent
surface). Use placeholders in the report; never record a URL, port, password,
token, native id or real hostname.

| Check | Why it needs the real home |
|---|---|
| `stackspirit orchestrator attach` prints one grant and holds until EOF | The real CLI and DB are the contract; the fake cannot prove the grant shape. |
| `stackspirit session lease <SESSION>` names the DesktopUi surface while held | Confirms the surface kind, holder and heartbeat. |
| A second writer without `--takeover` is refused with the holder name | Confirms the live-owner conflict text/exit class. |
| A second writer with `--takeover` replaces the lease; the first app flips read-only within one watch interval | Confirms the watch and the 60 s/5 s semantics end to end. |
| Closing the app releases within seconds; `session lease` shows no owner | Confirms the stdin EOF/release path on the real OS. |
| Kill the app hard; the lease is stale within 60 s and a new attach succeeds | Confirms the crash bound without promising a clean release. |
| Sleep past 60 s; the next check is read-only and a new attach gets a new token | Confirms the sleep/reissue rule. |
| An OpenCode window keeps writing after the takeover | Confirms the cooperative limit; the owner must see it before the UI claims enforcement. |
| A node-hosted orchestrator returns the typed `node_hosted` state and no button | Confirms the honest fallback on today's Mac. |
| Take over from a stopped local agent starts it; on an unpaired Mac the click reads "Pair this Mac", pairs once and then acquires the lease | Confirms the one-click `ensureTakeover` path (`ss-212`) end to end, and that nothing starts, pairs or attaches before the click. |
| No token appears in the app log, a snapshot, the DOM or an error card | An end-to-end scan with a canary is not possible on the real grant; use a debug build that wraps the child and checks captured output. |

The existing `scripts/verify-orchestrator-chat.mjs` remains the OpenCode/streaming
checklist. `scripts/verify-session-takeover.mjs` is the takeover equivalent:

```text
node scripts/verify-session-takeover.mjs --check
node scripts/verify-session-takeover.mjs --checklist
node scripts/verify-session-takeover.mjs --help
```

`--check` runs repository-only static checks for the shipped writer core, the
hermetic fake-`stackspirit` tests and fixtures, the Tauri commands and registration, the
bridge wire types and optional methods, the gated Take over UI and the takeover
e2e spec, then prints the fixed checklist above. `--checklist` prints the checklist
alone; `--help` prints usage. The script is inert: it never imports
`node:child_process`, spawns `stackspirit`, the app, an engine or a shell, opens a socket,
or reads `.env`, the keychain, `~/.stackspirit*`, app data, tokens or server profiles. It
only reads repository files. Exit codes are 0 when every static check passes or the
checklist/help is printed, 1 when a required repository file or symbol is missing,
and 2 on a usage error.

The checks above remain unrun. Passing `--check` is not owner evidence and does not
make takeover live on a node-hosted deployment.

### 7.6 CI rules

- No network, real `stackspirit`, real engine, keychain, `~/.stackspirit`, `~/.stackspirit-agent` or
  paid model call.
- Fake CLI only; temp `HOME`/`STACKSPIRIT_HOME`/`PATH`; no real app-data tree.
- Fixtures use placeholders and synthetic canaries.
- `node scripts/check-doc-links.mjs` and
  `bash scripts/check-public-readiness.sh` stay green.
- A test that only asserts `true`, or that skips the token-leak assertion, is not
  a writer test.

## 7.7 Cross-surface verification checklist (ss-219)

Run on 2026-11-29 with `scripts/verify-cross-surface.sh [stage1|stage2|stage3|workspace|all]`.
Every test is hermetic (temp dirs, fake clocks, fake adapters, fake `stackspirit`); nothing
reads `.env`, the keychain or `~/.stackspirit*`, opens a real server profile, or touches the
live global orchestrator session. This is automated evidence, not the owner-run §7.5
check against a live home.

| Stage | What is verified | Command | Result |
|---|---|---|---|
| 1. VPS <-> VPS | An isolated project orchestrator moves Home surface A -> B -> A with atomic DB epoch fencing (the stale writer is rejected) and the Universal Session transcript is kept | `cargo test -p stackspirit-core --test universal_session_e2e` (`vps_surface_a_to_b_and_back_fences_writers_and_keeps_transcript`) | pass |
| 2. Local <-> Local | Several paired surfaces resolve to the most recent one instead of `surface_ambiguous`; the opencode binary resolves from user and bundle dirs under a minimal launchd `PATH` (no `spawn_failed`); the capability check honors app search dirs | `cargo test -p stackspirit-agent --test orchestrator` (36) and `--lib orchestrator` (11) | pass |
| 3. Local <-> VPS <-> Local | Home -> Local Desktop take over -> back to Home switches surface cleanly; one Take over action, display-only surface badge | `cargo test -p spirit-core --test chat_writer` (27, incl. `a_local_takeover_then_hand_back_to_home_switches_surface_cleanly`); vitest `chatTakeover`, `ownershipBanner` (20) | pass |
| Workspace | runtime `cargo test --workspace` (3144 passed across the run's cargo suites, 0 failed); `cargo test -p spirit-core`; spirit-ui vitest (71 files, 655 tests); spirit-desktop typecheck and vitest (10 files, 25 tests) | `scripts/verify-cross-surface.sh workspace` | pass |

Checklist:

- [x] Stage 1: epoch fencing and transcript continuity, VPS A -> B -> A.
- [x] Stage 2: no `surface_ambiguous` with multiple pairings.
- [x] Stage 2: explicit opencode PATH resolution, no launchd `spawn_failed`.
- [x] Stage 3: Home VPS -> Local Desktop -> Home VPS surface switch.
- [x] Workspace suites green (runtime, spirit-core, spirit-ui, spirit-desktop).
- [ ] Owner-run §7.5 against a live home: still unrun. Live Local chat stays read-only.

## 8. What this design deliberately does not do

- It does not take over a node-hosted, remote-home or stopped orchestrator. Those
  sessions stay read-only with a safe reason and no action, and the composer stays
  disabled. Only an eligible co-located home-hosted session can take over, after
  the owner's explicit confirmation.
- It does not add a loopback engine proxy or hard writer fencing. A direct-engine
  writer is still possible until that slice lands.
- It does not add a node-side attach or an SSH attach. A node-hosted Local session
  stays read-only in this design.
- It does not use `stackspirit session takeover` as the chat writer path; that command
  has no durable token/heartbeat.
- It does not auto-take-over on open, on focus, on reconnect or after sleep.
- It does not persist, log or render the lease token, surface id, epoch or lease
  timestamps.
- It does not change the StackSpirit durable-log rule, the OpenCode HTTP/SSE contract,
  the server-chat gate or the renderer security boundary.
- It does not rotate the engine password or stop the OpenCode window.
- It does not promise a clean release after a crash; it promises no intentional
  orphan and a 60 s stale bound.
- It does not make the fleet ownership banner and the chat writer action the same
  thing.

## 9. Owner dependency and recommendation

The writer machinery from Phases 1–4 is implemented and tested, but it cannot
create a writer where StackSpirit does not provide one. Today's live deployment remains
**option D (read-only)**: the live Local path is node-hosted, and StackSpirit 0.5.1's
only durable attach command for a desktop UI is home-side. That is a StackSpirit-side
gap, not a StackSpirit UI bug. The options are:

| Option | What it needs | Recommendation |
|---|---|---|
| **A. StackSpirit node-side attach** — `stackspirit agent orchestrator attach <NAME> --holder … [--takeover]` on the node's paired surface, mirroring the home command | A small StackSpirit slice; the node already has the agent, the app endpoint and the paired surface. StackSpirit's manager/UI stay the same. | **Recommended** for today's Mac deployment; StackSpirit-side, not work this project can land alone. |
| **B. Co-located home deployment** — run StackSpirit on the StackSpirit home with a home-hosted orchestrator | The shipped Phase 1 home endpoint fallback; no proxy needed because the engine is loopback on the same host. | Good for a home console; requires the owner to choose and run that deployment, not today's Mac. |
| **C. Remote home attach + engine proxy/forward** | The deferred loopback engine proxy or an approved SSH forward. | Out of scope; do not combine it with this design. |
| **D. Keep read-only** | Nothing. | **Current outcome** until A ships or the owner chooses B. |

**Outcome:** the writer machinery is ready, but takeover is not live on today's
node-hosted Local chat. Option D is the current deployment; StackSpirit cannot
land A alone (it is a StackSpirit change) and cannot choose B for the owner. The app does
not ship a Take over button that always returns `node_hosted`; the node-hosted
path shows the safe reason and stays read-only. The manager, grant handling,
token rules, confirmation and release path are ready when A or B lands, and the
app never lies about the current state before then.

## 10. References

StackSpirit (read-only; never edited from a StackSpirit job):

- [`runtime/docs/design/v0.5.1/session-ownership.md`](../runtime/docs/design/v0.5.1/session-ownership.md)
  — the lease model, `DesktopUi`, attach, takeover, read-only rules and the
  explicit statement that the proxy is deferred.
- [`runtime/crates/stackspirit-cli/src/cmd/orchestrator.rs`](../runtime/crates/stackspirit-cli/src/cmd/orchestrator.rs)
  — the `attach` command, arguments, grant printing, stdin hold and release.
- [`runtime/crates/stackspirit-core/src/surface/orchestrator.rs`](../runtime/crates/stackspirit-core/src/surface/orchestrator.rs)
  — `Orchestrator::attach`, `AttachGuard`, the node-hosted refusal and the
  endpoint `owner`/`access` projection.
- [`runtime/crates/stackspirit-core/src/surface/takeover.rs`](../runtime/crates/stackspirit-core/src/surface/takeover.rs)
  — `takeover_inner`, `TAKEOVER_DRAIN_SECS` and the takeover note.
- [`runtime/crates/stackspirit-core/src/surface/lease.rs`](../runtime/crates/stackspirit-core/src/surface/lease.rs)
  — `LeaseGuard`, the 5 s heartbeat, the 60 s stale window and `check_lease_with`.
- [`runtime/crates/stackspirit-protocol/src/surface.rs`](../runtime/crates/stackspirit-protocol/src/surface.rs)
  — `SessionOwner`, `OrchestratorAttach`, `OrchestratorEndpoint`, `EndpointAccess`.
- [`runtime/crates/stackspirit-agent/src/orchestrator.rs`](../runtime/crates/stackspirit-agent/src/orchestrator.rs)
  — the agent endpoint: `location: node`, `owner: None`, `access: ReadOnly`.
- [`runtime/crates/stackspirit-cli/src/cmd/agent.rs`](../runtime/crates/stackspirit-cli/src/cmd/agent.rs)
  — `stackspirit agent orchestrator` has only `endpoint`, not `attach`.

StackSpirit:

- [`docs/ORCHESTRATOR-CHAT.md`](ORCHESTRATOR-CHAT.md) §4.9 and §5 — the read-only
  ownership contract, the renderer boundary and the separate worker-session
  takeover.
- [`docs/HANDOFF-DESKTOP-UI.md`](HANDOFF-DESKTOP-UI.md) §5.1 item 3 — the owner
  decision and the open takeover/writer-fencing item.
- [`docs/SERVER-CHAT-OPTIONS.md`](SERVER-CHAT-OPTIONS.md) §1.1 — the direct-attach
  lease gap and why the proxy is the eventual enforcement point.
- `crates/spirit-core/src/engine/chat/` — `model.rs` (`ChatOwnershipView`,
  `ChatAccess`), `endpoint.rs` (`ResolvedEndpoint`, the agent resolver),
  `local.rs` (`send_turn`, the session record, `ChatEndpoint`).
- `crates/spirit-core/src/stackspirit/client.rs` — `session_takeover`, the separate
  one-shot worker-session path.
- `packages/spirit-ui/src/next/ChatView.tsx` — the chip, `ReadOnlyNotice` and the
  fleet `OwnershipBanner`.
- `packages/spirit-ui/src/bridge/SpiritBridge.ts` — `ChatBridgeSurface`, the
  optional `chat` methods and `sessions.takeoverSession`.
- `scripts/check-doc-links.mjs`, `scripts/check-public-readiness.sh` — the static
  checks for this document.
