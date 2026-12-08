---
job: ui-8-parity-check
status: done
branch: job/ui-8-parity-check
commits: ["0c696e31"]
tests: "playwright e2e/ui-parity-geometry.spec.ts: 14 passed (7 checks x light/dark), headless, MockBridge build. Other suites not run."
---

# ui-8 parity check report

## What landed
- `apps/spirit-desktop/e2e/ui-parity-geometry.spec.ts`: asserts sidebar 280, nav row 32/pitch 34, header toolbar 44, seat 28, send 32, chevron 14, popover 240-420 / max-height 360 / 8px gap above / row 34, fixed 54px job rows inside `.ui-scroll`, 2px focus ring. Runs in light and dark.
- `docs/UI-PARITY-AUDIT.md` section 6: measured reference vs StackSpirit table, accepted deviations with reasons, filed deltas D1-D5.

## Reference
Real DeepSeek Harness web app (`dsh web`, `/tmp/dsh-ref`), headless Chromium. Reference dark is **real** (body `rgb(21,21,23)`), measured the same geometry as light. Dark was compared by geometry only, not pixel diff.

## Not met / honest limits
- The acceptance "every audit row matched or accepted" is **not fully met**: D1 (attach `+` 28 vs 32px) and D2 (popover padding 5 vs 4) are real deltas I could not fix, since `owns` excludes CSS/TSX. Filed in the audit.
- The reference has no provider, so its chat, settings and model-list surfaces could not be measured (D3); those audit rows stay source-derived. Native Tauri was not checked.
- No screenshots committed (`docs/ui-parity/` not in `owns`).
- The parity test compares against recorded constants, not the live reference. Full desktop e2e/vitest not re-run.
- I did not run the gates `review`/`secret_scan`/`owns_respected` tooling myself; only `docs/UI-PARITY-AUDIT.md` and `apps/spirit-desktop/e2e/` changed. The reference URL token was never printed or written.

questions_for_owner: none
