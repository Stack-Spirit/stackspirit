# Shared Brain

Status: **implemented in the working tree; owner evidence pending.** Nothing here is released
or verified against a live Hindsight install. Unit tests and fake command runners are not live
evidence (see [Unverified](#unverified-owner-run)).

The Shared Brain is a local, per-scope memory the orchestrator and its workers can recall from.
A scope is `global` or a project name.

## Storage

Each scope owns a directory under the runtime home, `<home>/brains/<scope>/`
(`runtime/crates/stackspirit-core/src/brain/mod.rs`):

- **Hot tier** — `MEMORY.md` (stable truth) and `DECISIONS.md` (locked choices). Each is capped
  at 6,000 bytes; an overflowing update drops the oldest bullet lines. A short slice of each rides
  in the Brain Snapshot that `session_context` carries.
- **`retained.jsonl`** — the local log of retained entries (`note`, `decision`, `fact`,
  `job_report`, `compaction`), each with its source and a `synced` flag.
- **`MENTAL_MODEL.md`** — the cached standing mental model written by `reflect`.

## Hindsight and the fail-open fallback

Hindsight (`hindsight-embed`, installed with `uv tool install hindsight-embed`) is an optional
sidecar for deeper memory. It is never bundled. Every call goes through a command runner with a
timeout. When the binary is missing, exits non-zero or times out:

- `recall` answers from the local lexical (BM25-style) index over `retained.jsonl` and the hot
  tier, and
- `retain` still persists locally (the entry stays `synced: false`), and
- `reflect` falls back to a local digest.

`brain status` reports `mode: "hindsight"` or `"fail_open_local"`.

## Lifecycle hooks

Both hooks are fail-open: a Hindsight outage degrades to the local log and never blocks
compaction or a job transition.

- **`PreCompact`** — retains the (already redacted) turns a compaction is about to fold into the
  session's project brain, and also the global brain for a project session.
- **`JobCompleted`** — retains a bounded summary of the job's `report.md` and starts an
  asynchronous reflect. A job with no readable report gets a one-line completion note.

## CLI

All commands take `--scope <SCOPE>` (default `global`) and the global `--json` flag.

| Command | Purpose |
|---|---|
| `stackspirit brain status` | sidecar state, hot-tier sizes, retained and unsynced counts |
| `stackspirit brain snapshot` | the compact Brain Snapshot (mental model + hot tier) |
| `stackspirit brain recall <QUERY> [--limit N]` | recall from Hindsight when installed, plus the local index |
| `stackspirit brain retain <CONTENT> [--kind note\|decision\|fact]` | retain an entry (secrets redacted) |
| `stackspirit brain reflect` | refresh the mental model |
| `stackspirit brain install` | `uv tool install hindsight-embed` |

Writes (`retain`, `reflect`, `install`) are for the interactive/orchestrator CLI.

## MCP tools

- `brain_recall` — read-only; arguments `query` (required), `scope`, `limit` (1–50, default 8).
  Available to orchestrators and workers.
- `brain_retain` — write; arguments `content` (required), `scope`, `kind`. Orchestrator and
  interactive surfaces only; needs the live lease.
- `brain_reflect` — refresh the mental model; argument `scope`. Same restrictions.

## Desktop Brain tab

An orchestrator session (`global` or a project) shows a Brain tab beside Chat when the bridge
provides `brain` (`packages/spirit-ui/src/next/BrainView.tsx`). It shows sidecar status
(`Active` or `Hot-tier fallback`), a Reflect action, a Recall search, and an
`Install Hindsight` button that acts only on click.

The tab opens on **Documents** (the mental model, `MEMORY.md` and `DECISIONS.md` from the
snapshot). A segmented `Documents | Graph · N` switcher, where `N` is the node count once the
graph has loaded, moves to the knowledge graph.

### Graph loading

The graph comes from `brain.graph(scope, query?)` (`brain_graph` in the Tauri bridge) and is
fetched lazily: on the first Graph open, and again when the scope changes. A recall made while
on Documents does not fetch the graph; the query is kept and applied when Graph is next opened.
A recall made while on Graph refreshes the graph with that query.

- **Loading:** a 420px skeleton reading “Building knowledge graph…”.
- **Ready:** the graph fades in.
- **Empty:** “Nothing in the graph yet” when there are no nodes.
- **Error:** the error text with a **Retry** button.

### Graph interaction

- **Nodes** are pills coloured by kind: entity, decision, fact, job, session, topic; any other
  kind uses a neutral colour. Edges carry a relation label, shown for edges touching the
  hovered or selected node and for highlighted edges.
- **Selection:** click or press Enter/Space on a node to open its detail panel (label, kind,
  summary, timestamp, and connected nodes with their relations). Clicking a connected node
  selects and centres it. Clicking empty canvas deselects.
- **Recall highlighting:** after a recall, matching nodes and their one-hop neighbours stay
  lit and the rest dim. **Clear recall highlight** removes it.
- **Type filters:** All, Entities, Decisions, Facts, Jobs, Sessions. A filter with no matches
  shows “No nodes of this type yet.”
- **Pan and zoom:** drag to pan; the mouse wheel zooms around the cursor, clamped to 0.4x–2.5x.
  The **+**, **−**, **Fit** and **Reset** controls zoom in, zoom out, frame the visible nodes,
  and return to the default view.

The viewer, recall, reflect and graph call the real bridge. The preview `MockBridge` also
implements a preview graph (a fixture), and a preview result is not evidence. This feature is
not owner-verified or released.

## Privacy

- Memory is local, under the runtime home. Nothing is sent anywhere by the brain itself except
  to the local Hindsight sidecar when installed.
- The AI sees memory content but never secret values. Text entering or leaving the brain passes
  the vault redactor and a token-shape scrubber.
- No API key or token is stored in brain records. Redaction is best-effort pattern matching;
  do not retain secrets deliberately.

## Unverified (owner-run)

- Live Hindsight command shapes (`retain`, `recall`, `reflect` argument forms) have not been
  run against a real `hindsight-embed`.
- The local fallback is a lexical BM25-style index; whether an FTS5-backed alternative behaves
  differently, and how recall quality compares with Hindsight, is unverified.
- Hook capture on a real compaction and a real completed job is unverified.

Run [`OWNER-VERIFICATION.md` §4.11](OWNER-VERIFICATION.md#411-shared-brain-owner-checks-currently-unexecuted)
(`SB1`–`SB4`); every item is **NOT RUN** until you record a result.
