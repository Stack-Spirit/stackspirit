---
job: ui-6-fleet-jobs-inbox-fix-1
status: done
branch: job/ui-6-fleet-jobs-inbox
commits: ["bf89f01c"]
tests: "vitest run src/test/next src/test/ui (after npm ci): 466 passed, 2 failed (chatOwnership, ownershipBanner 'Running' vs 'Working'); the 2 failures are outside this diff."
---

# Fix round 1

1. **Regression:** `nextShell.test.tsx:405` asserted `aria-pressed` on the job row. The shared `Row` exposes selection as `aria-current="true"` (plus `data-selected`), and `primitives.test.tsx` covers that contract. Selection is still exposed to assistive tech, so I updated the assertion to `aria-current`. The test now passes.
2. **Full suite:** ran the whole `src/test/next` and `src/test/ui` suites after `npm ci`. The only failures are `chatOwnership.test.tsx` and `ownershipBanner.test.tsx` ("Running" vs "Working"). This diff does not touch those files or those strings. I did not run them on `main`, so "pre-existing" is inferred from the diff, not confirmed.
3. **Visual check in both themes:** not done. No CSS was edited and the app was not run; out of scope for this fix, so it is still open.
