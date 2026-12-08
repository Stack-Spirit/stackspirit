---
job: ui-6-fleet-jobs-inbox
status: done
branch: job/ui-6-fleet-jobs-inbox
commits: ["96604c8c"]
tests: "vitest: historyBrowser, inboxView, fleetRows (new), activeHistory, activeStagePromotion, contextPanelWrap pass (42). tsc and eslint clean for owned files."
---

# ui-6: fleet, jobs and inbox on shared primitives

- JobRows: `Row` (lines=2, fixed height, right meta column with lane/age/id, selected = accent step + left marker via Row). Wait-reason copy ("Waiting: …", `job-wait-reason`) kept as the row's detail line; stage/phase/model/planned chips and testids kept.
- Filters in a `Toolbar`; `EmptyState` for no jobs / no match (with Clear filters action).
- WorkersPage history rows use `Row`; empty history uses `EmptyState`.
- InboxView: filter chips in a `Toolbar` (role changed from group to toolbar; test updated), `EmptyState` keeps `inbox-empty` testid and copy.
- 100+ rows: pages of 100 jobs (in a `ScrollRegion`) and 50 inbox cards with "Show more".
- New test `fleetRows.test.tsx` (empty state, 150-row paging, selection).

## Caveats
- The worktree had no node_modules; I temporarily symlinked another worktree's (removed afterwards). That install lacks `@xterm/*`, so ~30 unrelated test files (importing the terminal views) fail to load here; they are unrelated to this diff.
- I did not edit CSS (not in `owns`): the old `nx-rows__list`/`nx-row` styles remain in theme.css; Row is styled by ui.css. Visual check in both themes was not run (no app run). A follow-up may drop the now-unused `.nx-row*` CSS.
- Inbox cards are paged, not virtualised.
