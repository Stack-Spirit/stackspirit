---
job: ui-7-shell-decision
status: done
branch: job/ui-7-shell-decision
commits: ["6d5eb5e7"]
tests: "vitest: nextShell (32) and new shellWidth (1) pass; tsc reports no errors in touched files. Gates list in brief is empty."
---

# ui-7: shell decision (partial, scoped to owned paths)

The brief gave no task detail, so I used docs/UI-PARITY-AUDIT.md shell rows (1-4) and gap G6.
Reference file used: `dsh-light-home.png` / `dsh-dark-home.png` captures (sidebar width 280, border at x=279).

- NextShell: sidebar default width 272 -> 280 (G6). Min/max and stored user widths unchanged.
- New test `shellWidth.test.tsx` asserts the default `--nx-side-w` is 280px.

## Not done (needs paths outside `owns`)
- `theme.css` still has 272px fallbacks (lines ~250, ~4562); it should become 280px. Not in owns.
- Sidebar nav rows on `Row` (34px pitch, 8px radius, footer menu row), page-header single-row styling, and the
  not-connected screen on `EmptyState` (ConnectPrompt lives in Welcome.tsx) all need CSS or Welcome.tsx changes.
  Sidebar.tsx, PageHeader.tsx and SpiritLoader.tsx are unchanged.
- Native selects listed under audit row 15 for General, ServerSecurity, CliMcpConnectPanel are not owned either.
- No visual check was run; the worktree had no node_modules (temporarily symlinked from another worktree, removed).
