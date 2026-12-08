# UI parity audit

Single writer: only the parity-audit job edits this file (see `docs/UI-PARITY-PLAN.md` §10.4).
Per-surface decisions are added below as they are made.

## 1. Reference environment decision (ui-0-reference-env-decision, verified 2026-12-01)

**Decision: run the real DeepSeek Harness web app (built from `$HOME/ref/deepseek-harness`,
MIT, read-only) and capture it with headless Chromium. No VNC, no Electron.** The Electron
desktop build is not needed: `apps/web` is the same client shell served by `dsh web`.

Host facts: no passwordless sudo; `Xvfb` and `google-chrome` present; Node 24.21 under
`~/.nvm/versions/node/v24.21.0/bin` (this is also where `pnpm` 11.28.5 lives; it is not on the
default `PATH`); Playwright Chromium in `~/.cache/ms-playwright`.

Verified, in order:

| Step | Result |
|---|---|
| Copy reference to `/tmp/dsh-ref` (reference untouched), `pnpm install --frozen-lockfile --ignore-scripts` | works, about 10 s |
| `pnpm --filter @deepseek-ai/dsh-web-frontend run build` straight away | fails: needs library outputs first |
| `pnpm run build:lib:host` | the `tsc` part succeeds (declarations needed by the client); the final desktop `tsdown` bundle fails and is **not required** |
| `pnpm run build:lib:client` | succeeds (about 3 min; fails if run before `build:lib:host`) |
| `pnpm --filter @deepseek-ai/dsh-web-frontend run build` | succeeds, `apps/web/dist` |
| Serving `dist/` statically | does **not** work: "web boot: `__ModuleLoader__` bootstrap facade is missing"; the host server is required |
| `pnpm dsh web --no-open --port 4180` (runs from source via tsx, `HOME` isolated) | works; prints a tokenised URL, without the token the server answers `unauthorized` |
| Headless Chromium (`--disable-gpu`) on the tokenised URL, 1280x800 | renders the full app: sidebar, composer, Preview Notice dialog |

Reproduce with `scripts/ui-parity-reference.sh build` then `serve`. The URL contains an access
token: keep it in `$DSH_WORK/url.txt` (mode 600), never in docs, reports or commits.

Method notes for later audit jobs:
- Screenshots go to `docs/ui-parity/reference/`. Use Playwright (`playwright-core` 1.61 from the
  reference install or from a StackSpirit worktree) with `--disable-gpu`; GPU/compositing
  differences are out of scope (plan §10.6).
- Dismiss the "Preview Notice" dialog first. A fresh `HOME` shows "Unable to create default
  workspace": choose a workspace before capturing chat surfaces. Model/provider seats need a
  configured provider, so the model menu may need fixture config. That is the open item for the
  7b job.
- Not used: Electron under Xvfb and VNC. That route (the earlier ui-0 job and plan §10) is **superseded**, not current; do not restore it.
- Rebuild cost is about 7-8 minutes cold, so keep `/tmp/dsh-ref` between runs.

## 2. Reference captures (ui-0b-reference-captures, verified 2026-12-01)

Method: the real DeepSeek Harness web app (`dsh web`, version `0.2.2-rc.5` from the read-only
checkout at `$HOME/ref/deepseek-harness`, commit `2e39e704`), driven by `playwright-core` 1.61.1
against headless Chromium (`chrome-headless-shell`, Chrome for Testing 159.0.8154.6, from
`~/.cache/ms-playwright`), `--disable-gpu`, viewport 1280x800. No Xvfb, no VNC, no Electron, no sudo,
no package installs. Node 24.21.0, pnpm 11.28.5.

Reproduce (from a clean `$DSH_WORK`; the tokenised URL stays in `$DSH_WORK/url.txt`, mode 600, never printed):

```sh
export DSH_WORK=/tmp/dsh-ref CHROME_BIN=$(ls ~/.cache/ms-playwright/chromium_headless_shell-1255/*/chrome-headless-shell)
bash scripts/ui-parity-reference.sh build    # about 7-8 min cold
bash scripts/ui-parity-reference.sh serve
node scripts/ui-parity-capture.mjs ref       # dsh-light-home.png, dsh-dark-home.png
# StackSpirit mock web build (outside the repo tree), then capture:
(cd apps/spirit-desktop && VITE_SPIRIT_MOCK=1 ../../node_modules/.bin/vite build --outDir /tmp/ss-mock-dist --emptyOutDir)
node scripts/ui-parity-capture.mjs ss        # ss-mock-light-home.png, ss-mock-dark-home.png
```

Capture flow for the reference: open the tokenised URL, click **Continue** on the Preview Notice,
choose the pre-created folder `$DSH_WORK/home/demo-workspace` in the in-app "Select Workspace
Directory" dialog, close the "Get started" sign-in card if it appears, then screenshot the home
composer. No provider or API key is configured, so the model menu shows "Select model" only.

| File (`docs/ui-parity/reference/`) | What | Theme |
|---|---|---|
| `dsh-light-home.png` | DeepSeek Harness web, home/composer with workspace `demo-workspace` | light |
| `dsh-dark-home.png` | same screen | **dark (real)**: the app follows `prefers-color-scheme` (`data-ds-theme-source="system"`); Chromium is launched with `colorScheme: dark`, body background becomes `rgb(21, 21, 23)` instead of `#fff`; the file differs from the light one (the capture script deletes it if the hashes were equal) |
| `ss-mock-light-home.png` | StackSpirit **mock web build** (`VITE_SPIRIT_MOCK=1`, not native Tauri, no real host) | light |
| `ss-mock-dark-home.png` | same, mock | dark (differs from light) |

Not captured: StackSpirit native Tauri (needs a display server and the Rust build; Xvfb is out of
scope here), any chat/session, settings, model-menu or plugin surfaces of either app (no provider
configured), and the sign-in flow beyond the "Get started" card. The earlier `dsh-dark-home.png`
that was byte-identical to the light capture was invalid and has been replaced.

## 3. Per-surface audit (ui-1-audit, 2026-12-01)

**Evidence levels, stated plainly.** Only the *home / shell* screen was captured, in light and in a
real dark theme, for both apps (the four PNGs in §2). No provider is configured on the VPS, so no
chat, transcript, model menu, settings, fleet, jobs or inbox screen of the reference could be
captured, and the StackSpirit capture is the **mock web build** (not native Tauri). Every row below
is therefore marked **C** (decision read off a capture) or **S** (decision derived from the
reference source at `$HOME/ref/deepseek-harness`, commit `2e39e704`, versus the StackSpirit
source in `packages/spirit-ui/src/next/`). **S rows must be confirmed by a capture** once a fixture
provider exists (open item for the first phase job that owns the surface). GPU/compositing
differences are out of scope (plan §10.6). Capture file names are relative to
`docs/ui-parity/reference/`.

**Dark reference:** real. `dsh-dark-home.png` differs from the light capture (body
`rgb(21, 21, 23)`, `prefers-color-scheme`). Dark rows are available for the shell/home only; for
every other surface dark is **not yet captured** (not "N/A": the app has a real dark theme).

### 3.1 Measured reference values (all tied to a source file)

| Value | Reference | Source / capture | StackSpirit today |
|---|---|---|---|
| Composer seat chip | 28px high, padding `0 4px 0 8px`, 13/20 secondary label, 4px gap, caption chevron 180° on open (120ms) | `ui-model-selection/.../ModelSelect.module.css` `.trigger`, `.chevron`; `dsh-light-home.png` ("Select model ⌵") | `ModelSeat` exists in `ComposerBar.tsx:669` (single seat with root/model/reasoning/harness views) |
| Seat effort value | same 13/20, caption tone, shrinks first (`flex-shrink:1000`) | same file `.triggerEffort` | not verified; check in ui-2 |
| Seat popover | `min-width 240`, `max-width 420`, `max-height min(360, 100dvh-96)`, padding 4, opens **above** trigger (8px gap), z 1100 | `ModelSelect.module.css` `.menu` | `.nx-menu__pop` min-width 232, padding 5, radius 12, 1px border, absolute, placement prop; no max-height clamp |
| Menu row | min-height 34 (30 compact), padding `6px 8px`, 20px line | `ui-primitives/src/Menu.module.css` | `.nx-menu__item` (see theme.css `.nx-menu__item`), no shared row token |
| Group heading | sticky `top:0`, 11/16, weight 500, padding `4px 7px 2px`, tertiary colour, fill only once stuck (`data-stuck`), 3px between groups | `ui-primitives/src/MenuGroup.module.css` | none |
| Flow row (reasoning / tool disclosure) | collapsed height 24px (+ font delta), glyph 16, title 13 secondary, 2px separator dot | `ReasoningRow.module.css` `.root:not([data-expanded])`, `DisclosureRow.module.css` | rows are `min-height 26-28` and `1.4` line-heights, irregular |
| Transcript column | `max-width min(100% - 32px, 880px)`, centred, scroller full-bleed, side padding 16 | `ConversationRoot.module.css:479`, `ChatView.module.css` `.column` | not yet measured against 880 (check in ui-5) |
| Flow gap | 4px between process rows, 12px around a response, 16px before user input, 44px between steering batches | `ChatView.module.css` `--dsh-chat-flow-gap` | one rhythm (value to record in ui-5) |
| Sidebar | width 280 (border at x=279), header 56 area, "New Session" 38px bordered button radius 8, nav rows 34px pitch (138/172/206), section label "Workspaces" with 3 trailing 16px icon buttons, selected session row filled, radius 8 | `dsh-light-home.png`, `dsh-dark-home.png` | width 272 (border at x=271), server card + 2 rows pitch 34 (190/224), `.nx-row-item` min-height 32, radius `--nx-radius`; `ss-mock-light-home.png` |
| Focus ring | 2px ring, no offset on chips (`box-shadow 0 0 0 2px` on `:focus-visible`) | `ModelSelect.module.css` `.trigger:focus-visible` | per-class `:focus-visible` list (theme.css:380-392), 39 `outline` rules, no single token |
| Motion | 120ms ease on chevron, hover fades | `ModelSelect.module.css` | 100ms / 120ms / 150ms mixed (theme.css:245, 836, 1885) |

Note on plan §3 (focus ring "2px, offset 2px"): the reference chip ring is a 2px box-shadow with
**no offset**. Decision: `FocusRing` uses a 2px ring, offset 0 on compact chips and rows, offset 2px
only on standalone controls (buttons, inputs) where a gap does not touch a neighbour.

### 3.2 Decisions per surface

| # | Surface | Decision | Reference (evidence) | Primitive | Phase job |
|---|---|---|---|---|---|
| 1 | Shell: sidebar | Width 280, header block (brand + collapse icon) then a single bordered primary action row, then 34px-pitch nav rows; selected row = one accent step fill, radius 8, no weight change; section label 12/16 muted with trailing icon buttons; footer menu row pinned to the bottom. Keep StackSpirit information architecture (server card, Setup assistant, Local chat, Projects). | `dsh-light-home.png`, `dsh-dark-home.png` vs `ss-mock-light-home.png`, `ss-mock-dark-home.png` (**C**) | Row, Toolbar, FocusRing | `ui-6-shell` |
| 2 | Shell: page header / top bar | One spread row across the full width: title left, chips inline after it, actions right (host, Take over / Release, Workers, panel toggle); no stacked column, no mid-bar divider, no separate host row or owner card. The calm read-only sentence and the ownership line are a single line directly under the bar. Corrected 2026-12-02 on the owner's report (supersedes plan §4.1.1 and the earlier stacked implementation). Reference main pane has only a corner panel toggle at the top right. | `dsh-light-home.png` (top-right toggle) (**C**); plan §4.1 (**S**) | Toolbar | `ui-6-shell` (chat bar content: `ui-5-chat-transcript`) |
| 3 | Shell: empty/home state | Centred stack: logo + title, one control row (workspace, mode chips 28px), then the composer; no secondary paragraph. StackSpirit "not connected" screen keeps its copy but takes the EmptyState pattern (title, one sentence, one primary action; the second button demoted to a quiet action). | `dsh-light-home.png` (**C**) vs `ss-mock-light-home.png` (**C**) | EmptyState | `ui-4-fleet-jobs-inbox` defines the primitive use; `ui-6-shell` applies it to the home screen |
| 4 | Shell: loading / connection states | Skeleton/loader inside the content region, never a full-page replacement; connection status as a dot + label in the server card only. Not captured in the reference. | Not captured (**S**: `ConnectionIndicator.module.css`) | EmptyState, Row | `ui-6-shell` |
| 5 | Composer box | Single rounded card (reference radius ≈ 20, hairline, soft elevation), multi-line placeholder, bottom row: `+` circle button (32), workspace-permission chip left, model seat + circular send right (32). StackSpirit keeps its stats dock under the card. Focus changes the hairline by one neutral step (already so in `.nx-composer:focus-within`). | `dsh-light-home.png`, `dsh-dark-home.png` (**C**); `ComposerBar.tsx`, theme.css:1735 (**S**) | Seat, Menu, Toolbar, FocusRing | `ui-2-composer` |
| 6 | Composer: seat | Keep the existing `ModelSeat` behaviour; restyle to the 28px chip (§3.1). The plan's "three separate controls" gap is **already closed** by `ss-258/259`; ui-2 re-bases it on `Seat`/`Menu`. | `ModelSelect.module.css` (**S**); `dsh-light-home.png` closed state (**C**) | Seat | `ui-2-composer` |
| 7 | Composer: popover | Adopt `Menu` chrome: min 240, max 420, max-height min(360, 100dvh-96), padding 4, opens above, row min-height 34 with `label … value ›`, search only above 4 entries, ordered-subsequence match, focus returns to the seat. | `ModelSelect.module.css`, `PopupSelectView.tsx`, `MenuGroup.module.css` (**S**) | Menu, MenuGroup, ScrollRegion, FocusRing | `ui-2-composer` (primitive from `ui-1-tokens-primitives`) |
| 8 | Composer: stats line | Keep the muted dot-separated line under the card; add tok/s and cache-hit only where the engine reports them. Not present in the home capture (no session). | plan §4.1.3 (**S**; not in captures) | none (text row) | `ui-5-chat-transcript` |
| 9 | Chat: transcript | Column capped at 880px (`min(100% - 32px, 880px)`), centred; user turns are right-aligned bubbles (max ~72% of the column, 12px radius, 10-12px padding, Meadow accent-soft surface, meta under the bubble; assistant text stays unboxed on the left; corrected 2026-12-02 on the owner's report, superseding the plan's "not boxed" wording); assistant text at body size; gaps 4 / 12 / 16 as in §3.1. | `ChatView.module.css`, `ConversationRoot.module.css` (**S**) | ScrollRegion, Row | `ui-5-chat-transcript` |
| 10 | Chat: reasoning rows | Collapsed 24px row: 16px glyph, 13/20 secondary title, 2px separator dot, one-line preview, streaming preview fades with a 48px mask; expanded body indented 22px; the **expanded** row's header is sticky inside its own body only. | `ReasoningRow.module.css` (**S**) | Row, FocusRing | `ui-5-chat-transcript` |
| 11 | Chat: tool rows | Same 24px disclosure row: status glyph, tool name, one-line summary; expansion shows args/result; one row per call. | `DisclosureRow.module.css`, `GenericCommandCard.module.css` (**S**) | Row | `ui-5-chat-transcript` |
| 12 | Chat: permission / quota / error cards | Sit in the transcript flow, not as banners; error card with message + one action. | plan §4.1.7, `QuotaNoticeHost.tsx` (**S**) | EmptyState (card variant) | `ui-5-chat-transcript` |
| 13 | Chat: scroll behaviour | Scroll inside the conversation scrollport with a sticky composer stack at the floor; turn rail is a sibling overlay (`TurnNavigator`), back-to-bottom control above the composer. | `ChatView.module.css:358-445`, `TurnNavigator.module.css` (**S**) | ScrollRegion | `ui-5-chat-transcript` |
| 14 | Settings / Harnesses | Provider surface as grouped list in a bounded scroll region with sticky group headings (11/16, 500); selects replaced by `label … value ›` menu rows (15 native `<select>` in 7 files, see §4); harness sign-in separate from provider keys. | `MenuGroup.module.css`, `Menu.module.css` (**S**); OpenCode only for catalog structure | Menu, MenuGroup, ScrollRegion | `ui-3-harness-providers` |
| 15 | Settings: general/other panels | Same chrome and row height; native selects in `GeneralSettings`, `ContextPanel` (4), `PromoteBackupDialog`, `FormClusterDialog` (3), `ServerSecurity`, `CliMcpConnectPanel` (2) move to `Menu` rows. | same (**S**) | Menu | `ui-3-harness-providers` for Harnesses/Providers; `ui-4-fleet-jobs-inbox` for Context/Promote/Cluster dialogs; `ui-6-shell` for General, ServerSecurity, CliMcpConnectPanel |
| 16 | Fleet / Workers | Fixed row height, 2-line clamp, right-aligned meta column, filter chips 28px, bounded region with edge fade. | `Menu.module.css` row metrics (34/30) as the row scale (**S**; no reference list screen exists, so the row scale is borrowed) | Row, ScrollRegion, Toolbar | `ui-4-fleet-jobs-inbox` |
| 17 | Jobs | As Fleet; wait-reason line stays as the second line of the row. **ui-12:** each row is a bordered block (1px `--ui-border-subtle`, radius 10px, 10px gap), a `minmax(0,1fr)` title column plus a `minmax(180px,auto)` meta column; one search + filter-pill bar, no second "Jobs" heading; evidence `dsh-desktop-jobs.png` vs `ss-desktop-jobs.png`. | same (**S**) | Row, ScrollRegion | `ui-4-fleet-jobs-inbox` |
| 18 | Inbox | As Fleet; decision options become compact chips/menu rows, not wide buttons. **ui-12:** inbox items share the block-row border/radius (1px `--ui-border-subtle`, radius 10px) with the same accent hover/focus step and left marker; evidence `ss-desktop-inbox.png`. | same (**S**) | Row, Menu | `ui-4-fleet-jobs-inbox` |
| 19 | Hover / selected / focus (global) | Hover = one background step; selected = hover step + left marker (StackSpirit chooses a 2px left marker; the reference sidebar uses fill only, so the marker is a StackSpirit addition required by plan §4.5); focus = 2px ring token. | `dsh-light-home.png` (selected "New Session" row, **C**); `ModelSelect.module.css` (**S**) | FocusRing, Row | `ui-1-tokens-primitives` |
| 20 | Empty states (global) | One pattern: title, one sentence, one action. | `dsh-light-home.png` (**C**), plan §4.7 | EmptyState | `ui-1-tokens-primitives`, applied per surface job |
| 21 | Motion | Scale: fast 120ms, base 160ms, ease. | `ModelSelect.module.css` 120ms (**S**), plan §4.8 | tokens | `ui-1-tokens-primitives` |

### 3.3 Transcript sticky group header: decision

**Decision: no sticky per-turn / per-group header in the transcript.** In the reference source the
only `position: sticky` elements inside the transcript are (a) the **expanded** reasoning row's
disclosure header, scoped to its own body (`ReasoningRow.module.css:18`), (b) code-block banners
(`CodeBlock.module.css:25`), and (c) the turn-navigator rail and the composer stack
(`TurnNavigator.module.css`, `ChatView.module.css:358-405`). Turn and message groups have no sticky
header; sticky headings exist only in menus (`MenuGroup.module.css`). StackSpirit therefore adds a
sticky header to menus and expanded reasoning bodies, and **not** to the message flow.

Limit of this evidence: the plan asked for this to be decided by watching a long conversation in the
running reference. That was **not possible** here (no provider, so no conversation can be produced;
see the top of §3). The answer is read from source. The first job that can run a fixture provider
(`ui-5-chat-transcript`) must confirm it with a long-conversation capture and update this section
in the same commit if it differs.

### 3.4 Primitive → surfaces

| Primitive | Surfaces (§3.2 row numbers) | Defined by |
|---|---|---|
| Menu / MenuItem / MenuGroup | 5, 7, 14, 15, 18 | `ui-1-tokens-primitives` |
| Seat | 5, 6 | `ui-1-tokens-primitives` |
| ScrollRegion | 7, 9, 13, 14, 16, 17 | `ui-1-tokens-primitives` |
| Row | 1, 9, 10, 11, 16, 17, 18, 19 | `ui-1-tokens-primitives` |
| EmptyState | 3, 4, 12, 20 | `ui-1-tokens-primitives` |
| FocusRing | 1, 5, 7, 10, 19 | `ui-1-tokens-primitives` |
| Toolbar | 1, 2, 5, 16 | `ui-1-tokens-primitives` |

Note: the plan's `packages/spirit-ui/src/ui/` directory does not exist yet; `Menu.tsx` currently
lives in `src/next/` and is a basic popover (no keyboard roving, no groups, no max-height).

## 4. Gaps

Severity: **P0** blocks use, **P1** visible wrongness against the reference, **P2** polish.

| # | Gap | Sev | Surface rows | Phase job |
|---|---|---|---|---|
| G1 | No shared focus-ring token: 39 ad-hoc `outline` rules and a hand-maintained `:focus-visible` selector list; controls missing from the list have no visible ring | P0 (keyboard users cannot see focus) | 19 | `ui-1-tokens-primitives` |
| G2 | `Menu` has no keyboard navigation, groups, sticky headings or height bound | P1 | 5, 7, 14 | `ui-1-tokens-primitives` |
| G3 | Native `<select>` remains in 7 files / 15 controls: HarnessesPanel 3, CliMcpConnectPanel 2, ContextPanel 4, FormClusterDialog 3, GeneralSettings, ServerSecurity, PromoteBackupDialog | P1 | 14, 15 | `ui-3-harness-providers`, `ui-4-fleet-jobs-inbox`, `ui-6-shell` |
| G4 | Panels scroll the page instead of a bounded region with a visible edge (10 `overflow-y:auto` rules; no `ScrollRegion`) | P1 | 7, 14, 16, 17 | `ui-1-tokens-primitives` then per surface |
| G5 | Rows irregular (26/28/32/34 min-heights, mixed line-heights) | P1 | 1, 10, 11, 16, 17, 18 | `ui-1-tokens-primitives`, `ui-4`, `ui-5` |
| G6 | Sidebar 272px vs reference 280px; nav-row, brand and primary-action metrics differ | P2 | 1 | `ui-6-shell` |
| G7 | Selected vs hover not distinguished beyond one fill; no left marker | P1 | 19 | `ui-1-tokens-primitives` |
| G8 | Empty states: mixed copy and spacing (e.g. two equal-weight buttons on the not-connected screen) | P1 | 3, 4, 20 | `ui-1-tokens-primitives`, `ui-6-shell`, `ui-4` |
| G9 | Motion durations 100/120/150ms mixed | P2 | 21 | `ui-1-tokens-primitives` |
| G10 | Menu popover width 232 / padding 5 vs reference 240 / 4, no max-height clamp | P2 | 7 | `ui-2-composer` |
| G11 | Dark-theme parity unverified beyond the shell; contrast retune pending (plan §10.1) | P1 | all | `ui-1-tokens-primitives` |
| G12 | Reference chat, settings, model-menu and long-conversation captures are missing (no provider); rows marked **S** are unconfirmed | P1 (process) | 5-18 | first job able to run a fixture provider; record in its report |
| G13 | StackSpirit side is the mock web build, not native Tauri; native-only chrome is unchecked | P2 (process) | all | `ui-6-shell` |
| G14 | Chat stats line lacks tok/s and cache-hit | P2 | 8 | `ui-5-chat-transcript` |

## 5. Maintenance

Phase jobs record their decision delta in their job report; the next audit job folds it into §3
(plan §10.4). Re-run the §2 capture flow after each phase; a regression is a changed decision.

## 6. Final parity pass (ui-8-parity-check, 2026-12-01)

Method: reference = DeepSeek Harness web app (`dsh web`, `/tmp/dsh-ref`, built copy of
`$HOME/ref/deepseek-harness`), headless Chromium `--disable-gpu`, 1280x800, reduced motion;
values read with `getBoundingClientRect`/`getComputedStyle`. StackSpirit = MockBridge web build
(software rendering), both themes via `?theme=light|dark`. Not native Tauri (G13 stays open).
Screenshots went to `/tmp` only; this job does not own `docs/ui-parity/`, so no new PNGs are committed.

**Reference dark: real, not N/A.** With `colorScheme: dark` the reference body is `rgb(21, 21, 23)`
(light: `rgb(255, 255, 255)`), `data-ds-theme-source="system"`. The reference popover measured the
same in both themes (240 wide, padding 4, max-height 360), so geometry is theme independent there.
Dark was compared by geometry and role tokens only, not by a pixel diff.

### 6.1 Measured geometry, reference vs StackSpirit

| Surface | Value | Reference | StackSpirit | Status |
|---|---|---|---|---|
| Shell | sidebar width | 280 | 280 | matched |
| Shell | nav row height / pitch | 32 / 34 (y 122, 156, 190) | 32 / 34 | matched |
| Shell | page header | no top bar; 28px panel toggle at top right | one 44px `Toolbar` from x=280 | accepted: StackSpirit needs a title/actions row (plan 4.1.1) |
| Shell | primary sidebar action | `New Session` 256x38, radius 8 | server card + `Setup assistant` / `Local chat` rows | accepted: StackSpirit information architecture kept by decision (row 1) |
| Composer | seat chip height | 28 | 28 | matched |
| Composer | send button | 32x32 | 32x32 | matched |
| Composer | `+` attach button | 32x32 | 28x28 | **delta, filed D1** |
| Composer | seat chevron | trailing in chip | 14px, trailing, within 8px of chip edge | matched |
| Popover | width | 240 (min 240, max 420) | 300 (min 240, max 400) | accepted: inside the 240-420 envelope, content sized |
| Popover | padding | 4 | 5 effective (rows 290 in 300) | **delta, filed D2** |
| Popover | max-height | 360 | 324 | accepted: stricter than the reference |
| Popover | placement | above trigger, 8px gap | above, 8px gap | matched |
| Popover | row height | 34 | 34 | matched |
| Popover | row chevron | trailing | 14px, trailing, within 12px of row edge | matched |
| Jobs/Fleet | row height | no reference list screen; row scale 34 borrowed | 54 (two-line = 34 + 20), one height for all rows, inside `.ui-scroll` | matched to the borrowed scale |
| Jobs/Fleet | toolbar | 28px chips | 44px `Toolbar` (`--ui-toolbar-h`) | accepted: per-surface toolbar token |
| Focus | ring | 2px | 2px on keyboard focus (seat) | matched |

### 6.2 Deltas filed (not fixed here)

This job owns only this document and `apps/spirit-desktop/e2e/**`, so CSS/TSX deltas cannot be fixed
in it. They are filed for the next UI job:

- **D1** attach `+` is 28px, reference 32px (`ComposerBar.tsx`, `composer-attach`). P2.
- **D2** popover inner padding is 5, reference 4: the old `nx-model-menu*` rules in `theme.css` still
  apply over the `ui-menu` chrome (ui-3 report). This is G10. Also drop those rules and the unused
  `.nx-row*` rules left by ui-6. P2.
- **D3** G12 stays partly open: no provider is configured on the reference, so its chat transcript,
  settings and model list (only the empty `Select model` menu, 240 wide) could not be measured. Those
  rows stay **S** (source-derived): transcript column 880, flow gaps and the section 3.3 sticky-header
  decision are not confirmed by a capture.
- **D4** G14 stays: the bridge has no `steps` or `tok/s`, so the stats line omits them (ui-3 report).
- **D5** From ui-7b: the `--ui-surface-hover`, `--ui-surface-selected` and `--ui-accent` definitions
  were not verified; sidebar geometry above is measured, its colours are not.

Not every audit row is matched or accepted: D1-D5 are open, filed deltas, not accepted deviations.

### 6.3 Gap table status

Re-measured here: sidebar (G6), rows (G5), seat, popover (G10 partly), focus (G1 for the seat only),
toolbar. G2, G4, G7, G8, G9 were delivered by the phase jobs and not re-measured per gap. G3 (native
selects in other files) and G11 (colour contrast retune) were not re-audited. G12, G13, G14: open.

### 6.4 Automated check

`apps/spirit-desktop/e2e/ui-parity-geometry.spec.ts` asserts the matched values above (sidebar 280,
nav row 32 / pitch 34, header 44, seat 28, send 32, chevron 14, popover 240-420 / max 360 / 8px gap /
row 34, fixed 54px job rows in a `.ui-scroll`, 2px focus ring) in light and dark, headlessly, on the
MockBridge build: `npx playwright test e2e/ui-parity-geometry.spec.ts` in `apps/spirit-desktop`.
Result: 14 passed (7 checks x 2 themes). It does not assert D1/D2 and does not talk to the live
reference; the reference numbers are recorded constants.

## 10. Desktop comparison (ui-10-desktop-parity-followup, 2026-12-02)

Reference: the **real DeepSeek Harness Electron desktop app** (`0.2.2-rc.5-2e39e70`) on the private VNC
display `:97`, driven over CDP (`--remote-debugging-port=9222`, window 1280x793). Screenshots in
`docs/ui-parity/reference/desktop/`. This supersedes the §1 "no Electron" decision for the reference side.

**StackSpirit side, stated honestly.** The native Tauri debug build compiled and launched on `:97` with
`--no-sandbox --disable-gpu` (it stayed on "Starting StackSpirit..." with no host/sidecar session, and this VPS
has no input-injection tool such as xdotool; no screenshot of that launch is committed, so it is not evidence here). So every `ss-desktop-*.png`
is the **same UI bundle built with `VITE_SPIRIT_MOCK=1`, in headless Chromium** at 1280x800 (and `-1600`
variants at 1600x1000), via `node scripts/ui-parity-capture.mjs ss-desktop`. It is a web-build comparison, not native.

Not reproducible here: the reference has no provider key (and none may be used), so it has **no assistant reply**
and its model popover reads "No models available." (`dsh-desktop-chat.png`, `dsh-desktop-composer.png`).
The shipped preview mock never holds a writer lease, so `ss-desktop-header-held.png` (and `-1600`) come from
`node scripts/ui-parity-capture.mjs ss-held`: a throwaway bundle built outside the repo that decorates
`MockBridge` chat views with the same held wire shape as `chatTakeover.test.tsx` and renders the real `NextShell`
(header shows holder name + Release, "You are writing here" line). Held state is also covered by that test.

| Surface | Reference shows | We showed | Change |
|---|---|---|---|
| User bubble | measured: padding `10px 16px`, radius `20px`, no border, 14/22, right-aligned, max about 70% of the column; time + copy icon below, right-aligned | padding `10/12`, radius 12, 1px border, max 72% (inline style overrode the CSS) | `MessageRows.tsx` inline style and `.nx-msg--user`: `10px 16px`, `20px`, no border, 70%. Measured at 1280 and 1600: bubble 258.4 x 42 px, identical to the reference for the same text |
| Composer seat/popover | permission mode left, model seat right of the controls beside Send; popover opens above, right-aligned | seat left next to "+", popover start-aligned | `ComposerBar.tsx`: `ModelSeat` moved into `.nx-composer__right`; popover `data-align="end"`; seat capped at 280px so the label is not truncated |
| Header | one row: title, mode chip, actions right; session tabs below | one spread row (ui-9), ownership line under the bar | no change; `ss-desktop-header-readonly*.png` confirm order at both widths |
| Settings / harnesses | Models page: one provider card, a one-line description, one API key field | Harnesses page stacked a duplicate section lede, a long lede and a long providers paragraph before the provider list | `SettingsView.tsx` drops the duplicate lede; `HarnessesPanel.tsx` lede cut to one line and the providers hint to one line. Provider list now starts about 100px higher in `ss-desktop-settings.png`. **Still open:** the "Harnesses" heading is repeated, and the badge row, BYOK and transport-note paragraphs remain (honesty copy, tested); a content decision for the owner |
| Settings / harnesses providers (ui-15) | DeepSeek Harness: provider cards + one dashed "Add model provider" button opening a popup. OpenCode (`packages/app/src/settings/providers/providers.tsx`): "Connected providers" list first, "Popular providers" with Connect, and a "View all" dialog with its own search; connect is a second dialog over the first | One flat grouped list with the search glued above the scrolling groups inside the OpenCode card (Available rows first, no clear connected split) | OpenCode card lists **only connected providers** (`Connected · n`) with Verify/Manage/Remove, plus a `+ Add provider` button. It opens a layered `Dialog` (new `ui/Dialog.tsx`) with a standalone search field above one scroll region; Connect opens a second popup for the key. Esc closes only the top layer, focus returns to the trigger, no stacked scrollbars. Evidence: `ss-desktop-settings-before.png` vs `ss-desktop-settings.png`, `-add-provider.png`, `-connect-provider.png`; refs `dsh-desktop-settings.png`, `opencode-web-settings.png` (OpenCode web UI served by `opencode serve`; no desktop binary here). StackSpirit shots are the `VITE_SPIRIT_MOCK=1` web build of `apps/spirit-desktop`, not native Tauri. **Still open:** the rest of the Harnesses page lede/badge copy (honesty text, tested) |


## ui-11 header right edge (2026-12-02)

Evidence: `docs/ui-parity/reference/desktop/ss-desktop-header-readonly{,-1600}.png` and `ss-desktop-chat{,-1600}.png`
(mock web build, `?scenario=owner-idle` / `chat-tools`; `ss-desktop-header-held*.png` unchanged, the mock cannot hold a
writer lease). The mock never offers Take over, so the inline button is covered by `chatTakeover.test.tsx`, not a PNG.

| Item | Reference | Ours before | Change |
| --- | --- | --- | --- |
| Header width | title, chips side by side, panel toggle at far right edge | bar already spread, toggle 12px from edge | unchanged (verified: toggle right edge 1587/1267 in a 1599/1279 pane) |
| Take over | same row as the ownership notice, right end | in the toolbar row, away from the notice | `ChatView.tsx` renders it in `.nx-chat-head__note` with `margin-left: auto`; the toolbar keeps only Release (held), Host, Workers |
| Ownership row | one line `Active on X · Idle · This session is active …` | two sentences, hint as a block `<p>` | dot separators, hint inline and ellipsised, duplicate "This window is read-only…" dropped when the banner shows |
| Spacing | tighter note row | 4px/6px note padding, 20px right | 2px/4px, right padding 12px to line up with the toggle |

## ui-12 jobs board rows and top bar (2026-12-02)

Evidence: `docs/ui-parity/reference/desktop/dsh-desktop-jobs.png` (real DeepSeek Harness Electron app, "Automation tasks"
page, captured over CDP `:9222`; the app runs on display `:77` on this host, not `:97`, which was blank) and
`ss-desktop-jobs.png` / `ss-desktop-inbox.png` (mock web build, `?scenario=busy`, project `stackspirit` → Workers, 1280x800,
headless Chromium; not native Tauri). The reference has no jobs, so its list is an empty state; the measured
reference facts are the header and search geometry, not row geometry. Row geometry comes from the owner feedback.

| Item | Reference → ours → change |
|---|---|
| Row separation | reference: list items are separate bordered cards → ours: rows shared one bordered surface split by hairlines, selected fill covered the whole row → each row is its own block: 1px `--ui-border-subtle`, radius 10px, 10px gap (`.nx-job-row`). Hover = accent border; selected = accent border + 3px left marker, fill only on the title column |
| Top bar | reference: page title flush at the content edge, actions right, search under → ours: title inset 12px vs list 24px, plus a second "Jobs" heading row (WorkersPage `h2` and a Toolbar title) → `WorkersPage` content uses `nx-page__inner--flush` (12px = header inset); the `h2` is gone; `JobRows` bar is the search on the left and `All / Running / Queued / Waiting` pills right-aligned on one row (`Toolbar` gained an optional `className`) |
| Row overlap | reference: n/a (no rows) → ours: planned-executor chip and `…` collided with the meta column → grid `minmax(0,1fr) minmax(180px,auto)`; name has `min-width:0` + ellipsis, chips wrap in the left column and clip with ellipsis, meta column `min-width:180px` |
| Inbox | reference: n/a → ours: bordered cards already, but hover/focus had no accent → same border token, radius 10px, accent hover/focus-within + left marker. Inbox items keep their own card markup (answer form, option buttons), so the shared piece is the block style, not the `Row` component |

Not verified: hover and selected states are covered by CSS and a DOM test, not by a screenshot (the mock opens no job
selection in a static capture).

## ui-13 header layout per owner spec (2026-12-02)

Evidence: `docs/ui-parity/reference/desktop/ss-desktop-header-readonly{,-1600}.png`, `ss-desktop-header-held{,-1600}.png`,
`ss-desktop-chat{,-1600}.png` (mock web build, headless Chromium, same caveat as above; captured with a 150px clip because the
header is now taller). Reference: `dsh-desktop-chat.png`.

**Inspected DOM chain (web build, 1280 wide, before the change):**
`header.nx-chat-head.nx-chat-head--bar > div.ui-toolbar > div.ui-toolbar__title > div.nx-chat-head__titles(display:flex,row) > h1 + chip + chip`
and `div.ui-toolbar > div.ui-toolbar__actions > div.nx-host--inline + button.nx-panel-toggle`. In the web build the
`.nx-chat-head--bar .nx-chat-head__titles` rule *does* reach the element (computed `display:flex; flex-direction:row`), so the
chips were inline there. The "stack" the owner saw is not reproducible in that chain; the real defect was structural: the host
control lived in the actions slot beside the toggle and the badges shared the title row. The native Tauri window could not be
driven on `:97` (no input tool), so this is a web-build finding, not a native one.

| Rule | Reference to ours to change |
|---|---|
| 1 Panel button at right edge | DeepSeek: toggle flush right. Ours: toggle was after the host control. Now the toolbar actions slot holds only actions + toggle, bottom-aligned on the badge row, `margin-left:auto`. |
| 2 Host under the title | Host moved out of `actions` into new `PageHeader` `host` prop, rendered in `.nx-chat-head__subrow` under the h1 (popover opens left-aligned). |
| 3 Badges next to each other | Chips now in their own `.nx-chat-head__chips` flex row (wraps only when the pane is too narrow); never stacked or full width. |
| 4 Active line + Idle together, sentence under | `.nx-owner--line` is a column: row 1 `Active on <surface>` + badge, row 2 the sentence; the dot separators are hidden. |
| 5 Take over at the right | Unchanged (`.nx-chat-head__note-action`, `margin-left:auto`, centered in the notice row). The mock never offers Take over, so it is covered by `chatTakeover.test.tsx`, not a PNG. |
| 6 Same format everywhere | Every top bar (chat, Workers/Fleet, Jobs page, Inbox, Server, Files) renders through `PageHeader`, so title, sub line, badges row and right edge toggle are shared. Settings is a modal with its own section head and the Jobs/Inbox list filter bars are in-page toolbars, not top bars; both left as is. |

Mock limits: `owner-idle` has no ownership chip (the `✎` badge) in the mock, so the PNG shows one badge plus `Ready`.

## ui-14 composer stats row (2026-12-02)

Evidence: `docs/ui-parity/reference/desktop/ss-desktop-composer.png` (1600x1000), `ss-desktop-composer-1280.png` (1280x800)
and `ss-desktop-composer-1280-details.png` (1280, details panel open), next to `dsh-desktop-composer.png`.
Honest note: the preview mock's orchestrator session reports no usage, so the row in these PNGs is the exact
`ComposerStats` markup injected into the real dock of the mock web build, styled by the real built CSS. The component
itself is covered by `composerStats.test.tsx`. Not native Tauri.

| Reference | Ours (`bbd269f2`) | Change |
|---|---|---|
| `⟳ 2 turns 5 steps · 175 tok/s · ▤ 72.2K tok · Cache hit 63% · ◔ 2%`, one centred row | `⟳ 1 turn · ▤ 3.2K tok · Cache hit 96%` with the ring wrapped to a second line; no `tok/s` or `steps` | `.nx-usage-pills` is `flex-wrap: nowrap`, 10px gap, 12px muted, `overflow: hidden`; each group is a part carrying its own `·`; cache hit is its own group; ring (14px) is last. `ChatView` derives `steps` (tool calls) and `tok/s` (output tokens / summed reply time) and omits either when not computable |

Narrow composer: the dock is a container (`container-type: inline-size`). Under 640px the `tok/s` group is dropped, under
520px `steps` too; it never wraps. With the details panel open at 1280px the dock is about 560px wide: `tok/s` drops,
`turns steps · tokens · cache · ring` stays on one line (`ss-desktop-composer-1280-details.png`).

## ui-16: header badges centred, toggle and Take over at the pane edge

Owner feedback: toggle not at the far right, badges stacked under the host, Take over not at the far right.
Measured on the `VITE_SPIRIT_MOCK=1` web build (not native Tauri) in headless Chrome, `owner-idle` scenario plus a
throwaway bundle that decorates MockBridge chat views as read-only/take-over-available and as held.

| Item | Before (measured, 1600 / 1280) | After |
| --- | --- | --- |
| Header width | `.nx-main` x 280..1599 / 280..1279; `<header>`, `.ui-toolbar` and the divider (toolbar `border-bottom`) all 280..1599 / 280..1279, so the header already spans the pane edge to edge in this build (also with the details panel open: 280..1200 / 280..880). The 60% divider was **not reproducible** here | unchanged, still full width |
| Toggle | right edge 1587 / 1267, 12px from the pane edge (`.ui-toolbar` `padding: 0 12px 6px`) | 1591 / 1271, 8px from the edge |
| Badges | inside `.nx-chat-head__titles` (a column flex) so they stacked under the host: chips y 62..86, x 292..467 | own row, sibling of the title block, `justify-content: safe center`, no wrap: gap left 266.4 = gap right 266.4 at 1600; 106.4 = 106.4 at 1280 |
| Take over | right edge 1587 / 1267, 12px from the edge (`.nx-chat-head__note` `padding-right: 12px`) | 1591 / 1271, 8px from the edge, inside the note row (y 79..109 in a row 71..119) |
| Host | under the title | unchanged |

Evidence: `ss-desktop-header-readonly{,-1600}.png` and `ss-desktop-header-held{,-1600}.png` (after) beside
`...-before{,-1600}.png`; reference `dsh-desktop-chat.png`. Known tight case: details panel open at 1280 (600px pane) with a
held writer: the badge row is clipped (never wrapped) rather than overlapping the title.

## ui-17: no runtime `<style>` tags, one thin header bar (owner direction 2026-12-02)

Owner direction 2026-12-02 (UI-PARITY-PLAN §0.1), from a live macOS `StackSpirit.app` screenshot.

1. **Packaged CSP.** `apps/spirit-desktop/index.html` carried an inline `<style>`; Tauri hashes it into `style-src`, and a hash disables `'unsafe-inline'` in WKWebView, so every React-rendered `<style>` (`PageHeader`, `Sidebar`, `NextShell`, `WorkerTerminalView`) was silently dropped in the packaged app (Playwright dev tests could not see it). All of that CSS now lives in `packages/spirit-ui/src/next/theme.css`, the page pre-paint colour moved there too, and `src/test/next/noRuntimeStyleTags.test.ts` fails if any `.tsx` under `packages/spirit-ui/src` renders a `<style>`.
2. **Header.** One full-width bar, 44px, 1px `--nx-line` hairline: title, inline host selector and one compact status indicator on the left (`Active on OpenCode · macbook · Idle` with the longer sentence in `title`/screen-reader text, or `Local · this Mac` / `Ready` when held); page actions, a compact 26px `Take over` / `Release`, then the panel toggle as the last control, 10px from the pane edge. The two-line note row is gone; a slim ~28px strip renders only for a writer error, a capability reason or the pairing explanation.

Measured on the `VITE_SPIRIT_MOCK=1` web build (not native Tauri), headless Chrome, `owner-idle`, light and dark at 1280 and 1600: header `h=44`, `w` equals `.nx-main`, toggle right edge 10px inside the pane, `document.querySelectorAll("style").length === 0`, note strip absent. Evidence: `docs/ui-parity/reference/desktop/ss-desktop-header-readonly-{light,dark}-{1280,1600}.png`. **Not captured:** the held state and `Take over` placement; the preview mock never offers a writer lease, so those are covered by `chatTakeover.test.tsx` / `shellBar.test.tsx` (Take over and Release sit in the actions group directly before the toggle).
