---
job: ss-264-surface-identity
status: done
branch: job/ss-264-surface-identity
commits: ["ed4e6ad1"]
tests: "runtime: cargo fmt/clippy -D warnings/test --workspace pass; scripts/cargo-gate.sh fmt, clippy --workspace, test -p spirit-core pass; npm run test -w @stackspirit/ui (chatTakeover, ownershipBanner) pass"
---

# ss-264 surface identity

## What changed
- **Protocol/store**: new `SurfaceKind` values `desktop`, `opencode-desktop`, `opencode-cli`, `opencode-web` (wire `snake_case`, store hyphenated); legacy `opencode` displays as `OpenCode`; unknown kinds show verbatim. `global.sql` CHECK lists widened; an older home is widened on open by rebuilding `surfaces`/`leases` from their own DDL (rows copied unchanged, idempotent).
- **Take over**: `orchestrator attach` with holder `stackspirit` records kind `desktop`, label `StackSpirit Desktop · <node>`, new epoch, same session. The desktop writer now passes that label.
- **Pairing**: `surface pair --kind opencode-desktop|cli|web`; `agent pair --app opencode-desktop|…` refines a legacy surface at token issue; join instructions use opencode-desktop; mirror fence and gateway accept the new kinds.
- **Orchestrator view**: MCP `session_context` now returns `owner` (qualified kind, kind_label, label, node, epoch, state; `{"state":"available"}` if none) and `session.native_session_id`. The endpoint document's owner reports the new kinds.
- **UI**: header chip/banner name OpenCode Desktop / CLI / Web / StackSpirit Desktop.
- **Migration**: `stackspirit surface migrate-identity [--dry-run] [--set <surface-id>=<kind>]`. Evidence-only (surfaces.app, metadata mode, label, holder); ambiguous rows stay `opencode` and get one `opencode-legacy` note; backs up to `<home>/backups/vowp-pre-surface-identity-<ts>.db` before first write (path printed/returned in the report); one note per migrated session; no `session_events` rewrite; second run is a no-op.
- **Docs**: `runtime/docs/concepts/surface-identity.md`, section in `docs/HANDOFF-DESKTOP-UI.md`.

## Tests
`stackspirit-core/tests/surface_identity.rs` (takeover → desktop + epoch bump + release → available; provenance migration, ambiguous stays, idempotent; override; session_context owner before/after takeover; legacy render), `stackspirit-store/tests/surface_kinds.rs` (old-home CHECK widening), UI `chatTakeover.test.tsx` kind cases.

## Owner block after takeover (from the unit fixture)
```json
"owner": {"kind":"desktop","kind_label":"StackSpirit Desktop","label":"StackSpirit Desktop · local","holder":"stackspirit","node":"local","mode":"interactive","state":"active","activity":"idle","epoch":2}
```
Before: `"kind":"opencode-desktop","label":"OpenCode Desktop · local","epoch":1`.

## Caveats / for the owner
1. **Not auto-run, and `global` needs your evidence.** Existing rows have no recorded mode, so the migration will not guess. On the Mac run `stackspirit surface migrate-identity --dry-run`, then `stackspirit surface migrate-identity --set <global's surface id>=opencode-desktop` (surface id from `surface ls`). I could not run it against the real home. The backup path is printed by that run.
2. **Release does not re-install the previous OpenCode owner.** Release returns the lease to `available`; the OpenCode surface reclaims it on its next heartbeat/acquire. Restoring it automatically needs a stored previous-owner stack, which I did not build.
3. Docs edits outside `owns` (`runtime/docs`, `docs/HANDOFF-DESKTOP-UI.md`) were requested by the brief's addendum.
4. `runtime/docs/reference/cli.md` was not regenerated for the new subcommand.
