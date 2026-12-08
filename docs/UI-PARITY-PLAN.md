# UI parity plan — DeepSeek harness as the look, OpenCode as the catalog

Status: **plan only, deliberately deferred.** The running priority is the global orchestrator
working end to end from StackSpirit desktop; this document exists so the restyle can start the
moment that is done, without re-deciding anything.

Owner decision (2026-12-01): match the DeepSeek harness look across the **whole app**, for both
our **dark and light** themes. Much of the existing UI already derives from it; the plan is about
closing the remaining gaps and unifying the pieces that drifted.

---

## 0. Vocabulary — "DeepSeek Harness" is not "DeepSeek"

Throughout this document:

- **DeepSeek Harness** (also *dsh*) is the **open-source desktop agent harness** at
  `https://github.com/deepseek-ai/deepseek-harness` (MIT License, Copyright (c) 2026 DeepSeek),
  checked out read-only on the VPS at `$HOME/ref/deepseek-harness`. It is an application: a
  chat surface, composer, transcript, model seat, settings.
- **DeepSeek** (the model/provider, DeepSeek-V4, the API) is unrelated to this document except as
  one of the providers a harness can use.

When this plan says "the reference", it means the **DeepSeek Harness desktop app**, not the model.

---

## 0.1 Owner authority and evidence rule (2026-12-02)

1. **The owner's words outrank this plan.** When an owner instruction and a line in this plan (or a
   row in `docs/UI-PARITY-AUDIT.md`) disagree, the owner is right. Correct the plan/audit and cite
   the owner; never implement the plan against the owner.
2. **No decision from source reading alone.** Every UI decision must be grounded in a **rendered**
   comparison of the affected state — capture StackSpirit (`scripts/ui-parity-capture.mjs ss`) and
   the reference (`ref`), place them side by side in the report, and list what changed. Source
   reading is supporting evidence only.
3. **Capture the disputed state**, not the home screen: a chat with a user message and an assistant
   reply, the composer popover, the header in read-only and held states, light and dark.
4. **If the desktop apps cannot be captured** (VPS has no sudo/GUI; Mac display capture may be
   unavailable), say so explicitly and use the web renderer of the same UI. Never claim a
   desktop-app comparison that did not happen.

---

## 1. The reference rule

| Concern | Reference |
|---|---|
| Look and interaction | **DeepSeek harness** — `$HOME/ref/deepseek-harness` (read-only) |
| Catalog / information architecture | **OpenCode** — `$HOME/ref/opencode` (read-only) |

DeepSeek harness is the default answer for *how it looks and behaves*: the composer seat, popover
chrome, `label … value ›` rows, scroll regions, selection highlight, spacing, chevrons, focus and
hover states, motion.

OpenCode is consulted only where DeepSeek has no equivalent: a large provider/model catalog with
search, provider grouping, free-first ordering and connected/available states. Any OpenCode-derived
surface is still **styled like DeepSeek**.

Both references are read-only. Never modify them from a StackSpirit job.

---

## 2. Reference inventory (what to extract, and from where)

The reference is the **DeepSeek Harness desktop app**, built from the open-source repository
`$HOME/ref/deepseek-harness` (MIT). Run the real desktop app for the audit; `apps/web` is only
a fallback if the desktop build cannot run on the VPS.

| DeepSeek file | What to lift |
|---|---|
| `packages/client/ui-model-selection/src/client/ModelSelect.tsx` | the composer seat, `Model / Effort` row pair, search threshold (>4 entries), ordered-subsequence matching |
| `packages/client/ui-model-selection/src/client/ModelSelect.module.css` | seat height, row height, chevron, hover, popover chrome |
| `packages/client/ui-model-selection/src/client/provider-order.ts` | provider ordering rules |
| `packages/client/ui-commands/src/client/PopupSelectView.tsx` | popover primitive: sections, search, keyboard, focus return |
| `packages/client/ui-primitives/src/MenuGroup.tsx` | grouped, sticky-section list inside a scroll viewport |
| `packages/client/ui-chat/src/client/chat/ReasoningRow.tsx` (+ css) | reasoning/effort presentation in the transcript |
| `packages/client/ui-chat/src/client/chat/ChatView.module.css` | transcript spacing, message rhythm, aside layout |
| `packages/client/ui-chat/src/client/chat/*.module.css` | row/hover/selection conventions used across the chat |

Extraction output is a small set of **role tokens and primitive components**, not a copy of their
CSS.

---

## 3. Theme model — both themes, one geometry

**Palette source of truth:** `design/brand/README.md` (Palette A · Meadow) and
`docs/HANDOFF-DESKTOP-UI.md` §3. Tokens live in `packages/spirit-ui/src/next/theme.css`.

Meadow palette (do not introduce new hues):

| Token | Hex |
|---|---|
| primary | `#43A85A` |
| deep | `#1E5B36` |
| sprout | `#CDEDB0` |
| light | `#F5F7F0` |
| dark | `#0D120F` |

The DeepSeek harness supplies **geometry and behaviour**, and its colour *roles* map onto Meadow:

| Role | Dark | Light | Notes |
|---|---|---|---|
| `surface.canvas` | app background | app background | same in both themes |
| `surface.raised` | cards/popovers | cards/popovers | one step of elevation only |
| `surface.overlay` | menus | menus | blur/shadow only in dark |
| `border.subtle` / `border.strong` | hairlines | hairlines | 1px, never 2px |
| `text.primary` / `text.secondary` / `text.muted` | three weights | three weights | no fourth grey |
| `accent` / `accent.hover` | selection | selection | used sparingly |
| `state.focus` | focus ring | focus ring | 2px, offset 2px, high contrast in both |

Rules:
- Geometry (heights, radii, spacing, chevron size, popover width) is **theme-independent**.
- Colour values stay Meadow; phase 1 **retunes contrast** where needed while keeping every hue
  inside the palette above (lightening/darkening a Meadow hue is allowed; adding a new hue is not).
- Nothing may exist only in dark: every surface must have a light counterpart in the same job.

---

## 4. Gap audit (what is already right, what is missing)

Already close to DeepSeek today: chat transcript rhythm, the composer's overall shape, the
Meadow palette, card elevation, the settings modal shell.

Known gaps to close (verified from the current tree):

1. **Composer** — three separate controls instead of one seat; no `Model / Effort` popover; no
   default model for orchestrators when the catalog is empty at attach time. *(being fixed by
   `ss-258`/`ss-259`; the restyle adopts that component as the primitive.)*
2. **Dropdowns/selects** — native/wide selects in Settings and Jobs; DeepSeek uses compact
   popovers with `label … value ›` rows and keyboard support.
3. **Scroll regions** — several panels scroll the page; DeepSeek scrolls inside a bounded region
   with a sticky group header and a visible edge.
4. **Rows and density** — Jobs, Fleet and Inbox use taller, irregular rows; DeepSeek uses a fixed
   row height with a 2-line maximum and a right-aligned meta column.
5. **Selection/highlight** — inconsistent hover vs selected styling; DeepSeek distinguishes them
   with one accent step and a left marker.
6. **Focus** — some controls have no visible focus ring; DeepSeek guarantees a 2px offset ring.
7. **Empty states** — mixed copy and spacing; unify to one pattern (title, one sentence, one
   action).
8. **Motion** — inconsistent durations/easing; adopt one small scale (fast 120 ms, base 160 ms).

---

## 4.1 Chat surface — the DeepSeek layout, in detail

The owner's reference screenshot shows the whole chat frame, not just the picker. Observed
requirements (to be confirmed against the real desktop app in phase 7):

1. **One top bar.** Session title, surface/host, ownership state and actions live in a single row
   (`Global orchestrator · Local · macbook · StackSpirit Desktop · Ready`), not a header plus a
   stack of badges. The Take over / Release action sits in that bar.
2. **Composer box.** A large bordered input with the placeholder
   `Message or run a task, / commands, @ files or sessions`; a bottom row containing `+`, the
   workspace chip (`Workspace Write ⌄`), and on the right the model seat
   (`DeepSeek-V4.1-Flash  High ⌄`) plus the circular send button.
3. **Stats line under the composer** (small, muted, dot-separated):
   `⟳ 2 turns 5 steps · 175 tok/s · ▤ 72.2K tok · Cache hit 63% · ◔ 2%`.
   We already collect turns/steps, tokens and cost; add tokens/s and cache-hit where the engine
   reports them.
4. **Transcript rhythm.** Message width capped (not full-bleed), assistant text at a comfortable
   measure, user turns visually distinct but not boxed like chat bubbles; reasoning/tool rows are
   compact and collapsible.
5. **Streaming.** Assistant text appears progressively as tokens arrive, with a working/thinking
   indicator between send and first token, and tool calls appearing as they run. No re-open needed.
6. **Tool activity.** One row per call with a status glyph, tool name and a one-line summary;
   expanding shows arguments/result. DeepSeek's `ReasoningRow`/tool cards are the reference.
7. **Empty and error states** sit in the transcript flow (e.g. a quota error card), not as separate
   banners.

These map to `packages/spirit-ui/src/next/ChatView.tsx`, the composer components and the message
components; `DeepSeek packages/client/ui-chat/src/client/chat/*` is the visual reference.

---

## 5. Target primitives (build once, use everywhere)

| Primitive | Replaces | Behaviour |
|---|---|---|
| `Menu` / `MenuItem` / `MenuGroup` | ad-hoc dropdowns, wide selects | bounded popover, keyboard, sticky sections, `label … value ›` rows |
| `Seat` | composer model/harness controls | closed-state single row with chevron |
| `ScrollRegion` | page-level scrolling in panels | bounded height, sticky header, edge fade |
| `Row` | job/fleet/inbox rows | fixed height, 2-line clamp, right meta column |
| `EmptyState` | scattered empty copy | title + sentence + single action |
| `FocusRing` | per-component outlines | one token, offset ring |
| `Toolbar` | mixed header rows | title left, actions right, one divider |

Every primitive ships with: dark + light screenshots, keyboard tests, and a focus test.

---

## 6. Phased plan

Each phase is one worker job (or two, split by surface), owns only the files it touches, and lands
with tests. No phase changes behaviour or information architecture — except phase 3, which adopts
the OpenCode catalog structure inside DeepSeek styling.

**Phase 0 — audit (docs only).** Screenshot every surface in both themes, map each component to a
primitive, list the exact CSS that must be replaced. Output: `docs/UI-PARITY-AUDIT.md` with a
component → primitive → job table.

**Phase 1 — tokens + primitives.** Add the role tokens (Meadow palette, contrast retuned) and the
primitives in `packages/spirit-ui/src/ui/`. Nothing consumes them yet except tests. This is the only
phase that touches global CSS.

**Phase 7 — reference environment on the VPS.** A setup job makes the comparison possible:

1. **Constraint (verified 2026-12-01):** this host has **no passwordless sudo**, so Xfce/x11vnc/most
   X utilities cannot be installed. `Xvfb` **is** present and `pnpm` is installed.
2. Preferred path: build the **DeepSeek Harness web app** (`apps/web`) and the StackSpirit
   web/desktop renderer, then capture screenshots with **headless Chromium** (Playwright/Puppeteer
   installed into the worktree — no root). Screenshots go to `docs/ui-parity/reference/`.
3. If an Electron build runs under bare `Xvfb` without a window manager, use it and capture with
   `xwd`/`capturePage`; otherwise use (2) and state the method in the audit.
4. VNC is optional, not required: the audit is grounded in captured screenshots plus the reference
   source code.
5. Re-run after each phase; a regression is a changed decision, not a pixel diff.

**Phase 7b — agent comparison.** The worker compares row heights, paddings, popover widths,
chevron positions, scroll behaviour, hover/selected/focus states and transcript grouping, then
writes the decision per surface. **The transcript sticky-group-header question is decided here**,
by watching the reference with a long conversation.

**Phase 2 — composer.** Adopt `Seat` + `Menu` for the harness/model/reasoning picker (supersedes
the `ss-259` implementation once it lands, keeping its behaviour). Applies to orchestrator, local
and setup chats.

**Phase 3 — Settings / Harnesses / providers.** Rebuild the provider browser on `MenuGroup` +
`ScrollRegion`: search, provider grouping, free-first, connected/available, API-key entry, harness
sign-in. OpenCode's catalog structure, DeepSeek's chrome.

**Phase 4 — Fleet / Jobs / Inbox.** Rows, filters, batch chips, the wait-reason line (already
reason-aware), empty states.

**Phase 5 — Chat transcript + reasoning.** Transcript spacing, reasoning rows, tool cards,
permission cards, cost/telemetry bar.

**Phase 6 — Shell.** Sidebar, page headers, loading shell, connection states, mobile drawer.

**Phase 7 — agent-driven visual comparison.** A worker runs both apps on the VPS (Xvfb + VNC or
Playwright), compares each surface against the DeepSeek harness web/desktop build, and records a
decision per surface in `docs/UI-PARITY-AUDIT.md`. This replaces any pixel/geometry fixture idea.

---

## 7. Job breakdown (ready to queue later)

| Job | Owns | Gate |
|---|---|---|
| `ui-0-audit` | `docs/UI-PARITY-AUDIT.md` | doc links |
| `ui-1-tokens-primitives` | `packages/spirit-ui/src/ui/**`, `packages/spirit-ui/src/styles/**` | UI tests + visual tests |
| `ui-2-composer` | `packages/spirit-ui/src/next/Composer*.tsx` | UI tests |
| `ui-3-harness-providers` | `packages/spirit-ui/src/next/HarnessesPanel.tsx`, `domain/providerCatalog.ts` | UI tests |
| `ui-4-fleet-jobs-inbox` | `packages/spirit-ui/src/next/{WorkersPage,JobRows,InboxView}.tsx` | UI tests |
| `ui-5-chat-transcript` | `packages/spirit-ui/src/next/ChatView.tsx`, message components | UI tests |
| `ui-6-shell` | `packages/spirit-ui/src/next/NextShell.tsx`, sidebar, loading shell | UI tests |
| `ui-7a-reference-env` | VPS only: Xfce/Xvfb + x11vnc, DeepSeek Harness desktop build, StackSpirit desktop under the same display, screenshots | environment check |
| `ui-7b-parity-audit` | `docs/UI-PARITY-AUDIT.md` (single writer) | doc links |

Each job must state in its report which DeepSeek file it used as the reference for each decision.

---

## 8. Acceptance criteria

- Every surface renders in **both** themes with the same geometry.
- One row height, one popover chrome, one focus ring, one empty-state pattern.
- Composer: one seat, `Model  Effort ›`, popover with Harness / Model / Reasoning rows, provider
  grouping, search above four entries, keyboard complete.
- Settings: one provider surface, harness sign-in separate from provider keys.
- No native `<select>` remains in a primary surface.
- Parity is judged by the per-surface decisions recorded in `docs/UI-PARITY-AUDIT.md`; a phase
  that changes a decision must update that document in the same commit.

---

## 9. Explicit non-goals

- No new features, no data-model changes, no transport changes.
- No change to the information architecture except the provider catalog (OpenCode structure).
- No copy rewrite beyond empty states and row meta.
- Not a rebrand: our palettes stay, only the role mapping is formalised.

---

## 10. Decisions and remaining questions

Decided by the owner (2026-12-01):

1. **Contrast** — phase 1 retunes contrast in both themes, staying inside the Meadow palette.
2. **Parity check** — the worker sets up a real graphical environment on the VPS and compares the
   **DeepSeek Harness desktop app** against StackSpirit desktop; no fixtures.
3. **Transcript sticky headers** — decided by that comparison, not in advance.
4. **Audit doc ownership** — `docs/UI-PARITY-AUDIT.md` has a **single writer**: only the parity
   audit job edits it. Phase jobs record their decisions delta in their report; the next audit
   job folds it in. This keeps one authoritative per-surface record.
5. **Interaction method** — VNC (X11) for the first audit so the agent can look and interact like
   the owner; Playwright for repeatable re-checks afterwards.
6. **Rendering** — both apps run with software rendering (`--disable-gpu`) under Xvfb, so the
   comparison is about layout and chrome. GPU/compositing differences are explicitly out of scope
   and must be stated as such in the audit when they come up.

Remaining questions: **none.** The plan is final; the work stays queued behind the orchestrator
priority and starts with `ui-0-audit` → `ui-1-tokens-primitives`.
