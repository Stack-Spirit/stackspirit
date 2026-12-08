# Surface identity

> **Status: current.** The session surface identity and the commands shown here are implemented on `main`.

Every session records **who holds it now**. This page is the canonical shape and the kind
vocabulary. A new orchestrator, and every migrated session, must match it exactly so a surface
can be moved with its full context.

## Kinds

| Store / CLI kind | Wire kind (`snake_case`) | Display name |
| --- | --- | --- |
| `desktop` | `desktop` | StackSpirit Desktop |
| `opencode-desktop` | `opencode_desktop` | OpenCode Desktop |
| `opencode-cli` | `opencode_cli` | OpenCode CLI (`opencode run`, TUI) |
| `opencode-web` | `opencode_web` | OpenCode Web |
| `opencode` | `opencode` | OpenCode (legacy: the mode was not recorded) |
| `desktop-ui` | `desktop_ui` | the holder name (other desktop UIs) |
| `chat`, `claude-code`, `mcp`, `mirror`, `api`, `agent` | same | unchanged |

An unknown kind is shown verbatim. Labels are `"<display name> · <node>"`.

## Canonical session identity

The home records, for each session and its current owner:

| Field | Where |
| --- | --- |
| `session_id`, `native_session_id` | `sessions`, `session_natives`; `session_context.session` |
| `node` | `leases.node`, `owner.node` |
| `surface` (kind + label) | `surfaces.kind/label`, `leases.surface_kind`; `owner.kind`, `owner.kind_label`, `owner.label` |
| owner epoch | `leases.owner_epoch`; `owner.epoch` |
| `cwd`, `project` | `sessions.cwd`, `sessions.project` |

`stackspirit orchestrator endpoint <name> --json` returns `owner` with the qualified `kind`, and
the MCP `session_context` returns the same block plus `session.native_session_id`:

```json
{
  "session": {"id": "01J...", "native_session_id": "ses_...", "project": "stackspirit"},
  "owner": {
    "kind": "desktop", "kind_label": "StackSpirit Desktop",
    "label": "StackSpirit Desktop · macbook", "holder": "stackspirit",
    "node": "macbook", "mode": "interactive", "state": "active",
    "activity": "idle", "epoch": 4
  }
}
```

With no lease the block is `{"state": "available"}`. No token, hash or surface id is included.

## Take over

The StackSpirit Desktop app attaches with holder `stackspirit`. That records a `desktop`
surface labelled `StackSpirit Desktop · <node>` and bumps the owner epoch. The session id,
native id and history never change. Release deletes the lease (`available`).

## Migration (additive, idempotent)

`stackspirit surface migrate-identity [--dry-run] [--set <surface-id>=<kind>]...`

- Qualifies `opencode` surfaces from stored evidence only: `surfaces.app`
  (`opencode-desktop|cli|web`), a `mode` metadata value, a saved label or holder that names the
  mode. Rows without evidence stay `opencode` and are noted once as `opencode-legacy`.
  `--set` supplies the owner's own evidence for a row.
- Rewrites the `leases` rows that name a migrated surface; a saved label that was the derived
  default (`OpenCode · macbook`) is regenerated, a label the owner chose is kept.
- Takes a database backup in `<home>/backups/` before the first write; one `note` event per
  migrated session; `session_events` payloads are never rewritten.
- Widening the `surfaces.kind` / `leases.surface_kind` CHECK lists on an older home happens on
  open, copying every row unchanged.
- A second run changes nothing.

Pairing records the mode too: `surface pair --kind opencode-desktop|opencode-cli|opencode-web`,
and `agent pair --app opencode-desktop|…` refines a legacy `opencode` surface when it pairs.
