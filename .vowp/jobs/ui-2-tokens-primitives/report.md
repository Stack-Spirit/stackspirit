---
job: ui-2-tokens-primitives
status: done
branch: job/ui-2-tokens-primitives
commits: ["2efeb7df"]
tests: "vitest src/test/ui: 38 passed (14 snapshots, light+dark); tsc --noEmit clean; eslint src/ui src/test/ui clean. Full suite: 746 pass, 2 fail (chatOwnership, ownershipBanner) - both fail identically on the base commit without my changes."
---

# Report

## What landed
- `theme.css`: `--ui-*` role tokens in light, explicit `data-theme="dark"` and system-dark blocks:
  `surface-{canvas,raised,overlay,hover,selected}`, `border-{subtle,strong}`,
  `text-{primary,secondary,muted}`, `accent`, `accent-hover`, `accent-ink`, `state-focus`,
  `shadow-overlay`. Geometry and motion (row 34/30, seat 28, menu 240-420 / max-h, focus 2px, fast 120ms,
  base 160ms) are theme-independent and defined once. Existing `--nx-*` tokens are untouched.
- Contrast retune (Meadow hues only, lightened/darkened): `border-strong` is now 3:1+ on surfaces
  (light `#7f8c7a`, dark `#5f7366`); `text-muted` light `#5a665c`; `state-focus` deep green (light) / sprout (dark);
  `surface-hover` dark `#243229`. A test enforces AA 4.5:1 for text/accent on every surface, 3:1 for focus
  and strong border, hue band 70-150 deg (no new hues), and that the system-dark block equals the explicit dark block.
- `packages/spirit-ui/src/ui/`: `Menu`, `MenuItem`, `MenuGroup`, `Seat`, `ScrollRegion`, `Row`,
  `EmptyState`, `FocusRing`, `Toolbar`, plus `ui.css` (role tokens only; a test forbids raw colours and `--nx-*` in `src/ui`). Nothing consumes them yet.
- Tests in `src/test/ui/`: dark+light snapshots for every primitive; keyboard/focus tests (menu arrows, Home/End,
  wrap, skip disabled, typeahead, Escape + focus return, Tab/outside close, Enter select; Row Enter/Space;
  Toolbar arrows; FocusRing; ScrollRegion edge fade).

## Reference used (decision -> DeepSeek file)
- Menu chrome, 240/420 width, max-height, padding 4, row 34: `ui-primitives/src/Menu.module.css`, `ModelSelect.module.css` `.menu`.
- Sticky group heading 11/16, weight 500: `ui-primitives/src/MenuGroup.module.css`/`.tsx`.
- Seat 28px chip, chevron rotates 180deg in 120ms, effort shrinks first: `ModelSelect.module.css`.
- Focus: 2px ring, offset 0 on chips/rows, 2px offset standalone (audit §3.1 decision).

## Decisions delta for the next audit job
- Menu/MenuItem/MenuGroup/Seat/Row/EmptyState/Toolbar/ScrollRegion/FocusRing now exist (audit G1, G2, G4, G5, G7, G8, G9 primitives side). Not yet applied to any surface.
- Selected = hover step + 2px left marker (`aria-current` on Row, `data-selected` on MenuItem).
- Sticky headings are always filled with the overlay surface (the reference leaves them transparent until stuck, using IntersectionObserver); simplified deliberately.
- `Menu` is the first-class replacement for `next/Menu.tsx`, with a different API (`children` node, not a render function); migration belongs to the composer/surface jobs.

## Notes
- Worktree had no `node_modules`; used `npm ci --ignore-scripts` (gitignored). Visual proof is DOM snapshots, not screenshots (no pixel capture was run).
- Two pre-existing failures (`chatOwnership`, `ownershipBanner`) are outside `owns`; left untouched.
