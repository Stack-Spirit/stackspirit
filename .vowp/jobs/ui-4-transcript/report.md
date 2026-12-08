---
job: ui-4-transcript
status: done
branch: job/ui-4-transcript
commits: ["d041c95e"]
tests: "vitest src/test/next: 425 pass, 2 fail (chatOwnership, ownershipBanner; same failures reported on base by ui-3, outside owns); tsc --noEmit clean; eslint clean on ChatView.tsx and MessageRows.tsx. Ran with node_modules temporarily symlinked from a sibling worktree (no pnpm on host); symlink removed."
---

# Report

## What landed
- New `next/MessageRows.tsx`: `ToolActivity` rows are now disclosure rows (button, `aria-expanded`, focus ring via `ui-focusable`): status dot, name, one-line summary, status word; expanding shows details in place. `data-testid`s and text unchanged.
- Transcript column capped at `min(100%, 880px)`, centred (audit row 9). User turns have no bubble: flat, left 2px marker.
- Non-hero conversation with no messages shows `EmptyState`.
- Sticky headers: none in the message flow, per audit §3.3.
- Test: tool rows expand/collapse (`toolActivity.test.tsx`).

## Gaps (outside owns)
- Styling is inline style objects because `theme.css` is not in `owns`; move to CSS in a later job. Light/dark rely on role tokens; no screenshots taken.
- `ChatToolActivity` (bridge/wire.ts) has only name/status/summary, so expansion cannot show arguments/result until the bridge adds them.
- `ChatMessageView` has no reasoning field, so no reasoning row was built.
- Errors already render inline via `TurnErrorCard`; not restyled onto the `ss-261` card since its CSS is in theme.css.
- Streaming reveal and working indicator (`TurnLoader`, 28px tail slot) already existed and were left as is; the §3.3 long-transcript capture was not done.
