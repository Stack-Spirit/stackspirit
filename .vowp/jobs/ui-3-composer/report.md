---
job: ui-3-composer
status: done
branch: job/ui-3-composer
commits: ["de7a5f7c"]
tests: "vitest (spirit-ui): 746 pass, 2 fail (chatOwnership, ownershipBanner - fail identically on base, outside owns); tsc --noEmit clean; eslint clean on ComposerBar.tsx and new test (orchestratorTurnErrors.test.tsx has a pre-existing unused-var error, not touched)."
---

# Report

## What landed (ComposerBar.tsx, tests only; ChatView.tsx unchanged)
- Closed state is the shared `Seat` (`<Model> <Effort> ⌄`); popover uses `ui-menu` chrome with `MenuItem` `label … value ›` rows for Harness / Model / Reasoning; Harness and Reasoning pickers are `MenuItem` lists (selected = `data-selected` + `aria-current`).
- Model list: `ScrollRegion` + `MenuGroup` (sticky headings), free-first then popular-provider order, search above 4 entries, current selection marked, arrow/Enter/Escape-with-focus-return unchanged.
- Stats line: new `ComposerStats` renders one dot-separated row `⟳ turns steps · tok/s · ▤ tokens · Cache hit % · ◔ ctx%`. Fields come from the bridge usage; absent fields are omitted. Tests: `composerStats.test.tsx`.
- Same component serves orchestrator, local and setup chats; harness lock reason and ss-259/ss-260 behaviour (no model PATCH, no send gate) untouched.
- Tests adapted: group headings (`.ui-menu-group__heading`), `data-selected` instead of `aria-checked`.

## Reference used
DeepSeek `ModelSelect.tsx/.module.css` (seat, row pair, >4 search), `MenuGroup` (sticky headings); OpenCode only for grouping/free-first.

## Gaps / decisions delta
- `ChatUsageView` has no `steps` or `tokens_per_second` yet, so those fields only show if the bridge adds them (read as optional `TelemetryUsage`); nothing is faked. Needs a bridge/core change outside `owns`.
- The shared `Menu` is uncontrolled (cannot open from `openModelPickerRequest`, no nested views, no search input), so the popover keeps its own state machine and uses `Seat`/`MenuItem`/`MenuGroup`/`ScrollRegion` plus `ui-menu` chrome. Group heading tier badge/count dropped (items still carry badges).
- Old `nx-model-menu*` rules in theme.css (not owned) still apply to width/search; cleanup belongs to a later job. No pixel screenshots taken; light/dark rely on role tokens.
