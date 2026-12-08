---
job: ui-7b-shell
status: done
branch: job/ui-7b-shell
commits:
  - 770412cd
  - 63ec0fc4
tests: "typecheck pass; vitest 754 pass / 2 fail (both pre-existing on base 10f5b4f5); eslint 2 errors (both pre-existing on base)"
---

# ui-7b-shell report

Cherry-picked `ed4c6704` -> `770412cd` and `61692fb0` -> `63ec0fc4` with no conflicts (NextShell auto-merged). Old report commits `37f7e609`/`a9791f5b` were not picked. `docs/UI-PARITY-AUDIT.md` untouched. Only files in `owns` changed.

## Components
- `PageHeader.tsx`: single `Toolbar` (title, sub, context chips in title slot; actions + PanelToggle in action slot). Outer `<header>` keeps `nx-chat-head` plus new `nx-chat-head--bar` modifier. New test `src/test/next/shellBar.test.tsx`.
- `NextShell.tsx`: boot label replaced by `<EmptyState title="Starting StackSpirit…" />`.
- `Sidebar.tsx`: selection/hover CSS added.
- `SpiritLoader.tsx`: not touched by either commit.

## Sidebar metrics: where each lives
- Width 280px: implemented in `NextShell.tsx:82` (`useResizable initial: 280`), already on base via `6d5eb5e7`, covered by `shellWidth.test.tsx`. NOT part of the cherry-picked commits' diff.
- Hover one background step: implemented, `Sidebar.tsx` `SIDE_CSS` (`.nx-side .nx-row-item:hover { background: var(--ui-surface-hover) }`), injected via `<style>`.
- Selected fill + 2px marker, no weight change: implemented, `Sidebar.tsx` `SIDE_CSS` (`[aria-current="page"]`: `--ui-surface-selected`, `inset 2px 0 0 var(--ui-accent)`, `font-weight: inherit`).
- 32px row height and 2px nav gap (34px pitch): pre-existing in `theme.css` (`.nx-row-item` min-height 32px ~L814; `.nx-side__nav` gap 2px ~L781). Only described in a comment by these commits, not new.
- Header reset: `PageHeader.tsx` `HEADER_CSS`.
- Not verified: that `--ui-surface-hover`, `--ui-surface-selected`, `--ui-accent` tokens are defined. A grep of `*.css` found no `--ui-surface-hover` definition (only `--surface-hover`), so they may be defined elsewhere (e.g. TS tokens) or fall back to nothing. Needs checking; no visual check was done.

## Gates (worktree had no node_modules; ran `npm ci --ignore-scripts`)
- `npm run typecheck -w @stackspirit/ui`: pass.
- `npm test -w @stackspirit/ui`: 754 passed, 2 failed:
  - `src/test/next/chatOwnership.test.tsx` (owner chip title)
  - `src/test/next/ownershipBanner.test.tsx` (take-over badge text)
  - Both also fail on base `10f5b4f5`: `git checkout --detach 10f5b4f5 && npm test -w @stackspirit/ui -- src/test/next/chatOwnership.test.tsx src/test/next/ownershipBanner.test.tsx` -> 2 failed. Pre-existing, not green.
- `npm run lint`: 2 errors, both on base too and in files outside `owns`: `next/HarnessLoginTerminal.tsx:33` (react-hooks/refs) and `test/next/orchestratorTurnErrors.test.tsx:115` (unused `_modelId`). Pre-existing, not fixed.

questions_for_owner: none
