# Harness continuity

When a harness becomes the orchestrator for a session, StackSpirit must (a) show the
canonical history and (b) continue the session **as far as that harness allows**. This
document is the capability model, the tier each harness gets, and the proof required
before the UI may claim a tier. The manifest (`HarnessManifest.continuity`, see
[`HARNESSES.md`](HARNESSES.md)) is authoritative.

## Two separate questions

- **Display is universal.** History always comes from the home `session_events`
  ([`SESSION-TAKEOVER.md`](SESSION-TAKEOVER.md)), never from a harness. A harness with no
  tier still shows the full history.
- **Continuation is tiered.** A tier says how far the harness can *continue* the
  conversation. It is declared per harness and never inferred.

## Tiers

`HarnessManifest.continuity` is an ordered list. The only valid order is the table order;
a repeated tier, an unknown tier or a different order is rejected when the manifest loads.
An empty list is valid and means display only.

| Tier | Meaning |
|---|---|
| `native_resume` | The harness resumes its own session id (OpenCode over its HTTP session id; Claude Code with `--resume <uuid>`; ACP `session/load`; Codex app-server). |
| `transcript_read` | The harness writes a readable transcript StackSpirit can parse (Claude Code JSONL) to display history and seed. |
| `capsule_seed` | No API and no readable store: start a new conversation seeded with an ASIF capsule (summary plus recent turns). |
| `mcp_bridge` | The harness speaks MCP: it pulls the session itself with `session_context` and appends turns back with `session_append`. |

## What the UI says

The chat and takeover affordance derives one sentence from the declared tiers
(`ContinuityAffordance::for_tiers` in `crates/spirit-core`):

| Declared tiers | Sentence |
|---|---|
| contains `native_resume` | **Continues natively** |
| no `native_resume`, but `transcript_read` or `mcp_bridge` | **Continues with context** |
| only `capsule_seed` | **New conversation with context** |
| none | **History only** (display only) |

Only `native_resume` may produce "Continues natively". A harness never gets a stronger
sentence than its manifest declares.

## Who gets which tier

| Harness | Tiers | UI sentence |
|---|---|---|
| OpenCode | `native_resume`, `mcp_bridge` | Continues natively |
| Claude Code | `native_resume`, `transcript_read` | Continues natively |
| Claude Desktop | `mcp_bridge` only | Continues with context |
| Every other built-in | `capsule_seed` | New conversation with context |
| A custom manifest without `continuity` | `capsule_seed` (the floor) | New conversation with context |
| A custom manifest with `continuity = []` | none | History only |

Notes:

- **Claude Desktop** has no public session API and an opaque local store. StackSpirit does
  not scrape that store. It continues only through the `stackspirit mcp` tools below, and
  only when the owner has added the StackSpirit MCP server to it. It is not a launchable
  harness, so it has no manifest; its tiers come from `mcp_client_continuity("claude-desktop")`.
- ACP harnesses and Codex have a *possible* `native_resume` (`session/load`, app-server).
  They stay at `capsule_seed` until that path is implemented and proven (below).
- Claude Code's `native_resume` runs through its transcript id; `transcript_read` is what
  lets StackSpirit read the JSONL for history and seeding.

## Proof required before a tier may be claimed

A tier is added to a built-in manifest only when a test in this repository proves it. The
UI must not claim a tier on the strength of documentation or vendor claims.

| Tier | Proof |
|---|---|
| `native_resume` | A test (fake harness acceptable) that starts a session, ends the process, resumes by the stored native id, and asserts the second turn reaches the same native session id. A failed resume must fall back to the lower tier and say so. |
| `transcript_read` | A fixture-based parser test: a real transcript sample is parsed into canonical events, and an unknown line is skipped without failing. |
| `capsule_seed` | A test that the seed prompt built from a capsule plus the last turns is delivered as the first message of a new native session. |
| `mcp_bridge` | Tests that `session_context` is bounded, secret-free and reports the right tail, and that `session_append` is idempotent and records actor and origin (`runtime/crates/stackspirit-core/tests/session_bridge.rs`). |

Before any claim of "Continues natively" in the UI, the continuation must also have been
exercised end to end against the real harness by the owner; that check is recorded in
[§4.8](OWNER-VERIFICATION.md#48-harness-continuity-owner-checks-currently-unexecuted)
of the owner checklist, not assumed.

## The MCP bridge

Two tools on `stackspirit mcp` (registered; see [`MCP.md`](MCP.md#continuity-bridge-tools)),
scoped to the session and surface the server was started with. They take no `session`
argument and refuse with `refused: no session is bound` when no session exists. The
read-only server lists only `session_context` and requires a `session` argument there:

- **`session_context`** — `turns` (default 20, at most 50). Returns the session
  (title, project, role, state), a `summary_of_earlier` (the latest capsule when there is
  one, otherwise a derived note about the turns before the window), `open_items` (open
  inbox items of the project and the capsule's blocked, next and open-question entries),
  the last N `turns` (`seq`, `ts`, `role`, `text`, `origin`), `turns_total`, `tail_seq`
  and `last_turn_seq`. It is read-only and works for a taken-over surface.
  - **Bounds.** Each turn is clipped to 2 000 characters; the whole document never
    exceeds 32 KiB. If it would, the oldest returned turns are dropped first
    (`turns_omitted_for_size`) so the newest turn is always present. `truncated` is true
    whenever earlier turns exist that are not in `turns`.
  - **No secrets.** Vault values are redacted exactly, and any word that looks like a
    provider key or private-key block is replaced with `[redacted]`. The AI sees secret
    names and metadata only, as everywhere else in StackSpirit.
- **`session_append`** — `role` (`user`, `assistant` or `note`, default `note`), `text`
  (at most 16 000 characters), `idempotency_key` (required, 1-128 characters of letters,
  digits, `-`, `_`, `.`, `:`) and `origin` (default: `mcp:<surface id>`). It appends
  one event to the canonical log and indexes it. A repeated key writes nothing and returns
  the original `seq` with `duplicate: true`, so a retried call never duplicates. The
  actor (`session:<id>/surface:<id>`) and origin are stored on the event
  (`raw.bridge`). The write requires the live lease like every other MCP write; text is
  redacted against the vault before it is stored.

On a control machine both tools run on the home over the same SSH path as the other
session tools. The paired-surface agent proxy (`stackspirit mcp --agent-socket …`) serves
them too: an enrolled Mac's MCP client pulls and appends the session through the agent
socket, and the Home checks the surface scopes and the live lease. A surface token without
`session.write:<session>` can still read the context and is refused on append.

## Where it lives

- Tiers, validation and the UI sentence: `crates/spirit-core/src/harnesses/continuity.rs`,
  `manifest.rs`, `toml.rs`.
- Bridge logic: `runtime/crates/stackspirit-core/src/session/bridge.rs`.
- Tools: registered in `runtime/crates/stackspirit-cli/src/mcp/` (`tools.rs` catalogue, `backend.rs` handlers) and tested in `runtime/crates/stackspirit-cli/tests/mcp.rs`.
