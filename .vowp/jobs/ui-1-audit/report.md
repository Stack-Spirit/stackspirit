---
job: ui-1-audit
status: done
branch: job/ui-1-audit
commits: ["a610ce71"]
tests: "node scripts/check-doc-links.mjs: PASS (374 files); no TBD in audit"
---

# Report

Wrote `docs/UI-PARITY-AUDIT.md` §3-§5 (only owned file changed): measured reference values, 21
per-surface decisions (each with reference evidence, primitive, phase job), the sticky-header
decision, primitive-to-surface map, and a 14-row Gaps table (P0/P1/P2).

Limits, stated in the audit (please read):
- Only the home/shell screen exists as captures (light + real dark, both apps). No provider is configured,
  so chat, model menu, settings, fleet/jobs/inbox of the reference could not be captured. Those rows are
  marked **S** (derived from reference source `2e39e704` vs StackSpirit source), not **C** (captured).
  Dark for non-shell surfaces is "not yet captured", not N/A.
- Sticky header decision: **no sticky group header in the transcript** (only expanded reasoning body
  header, code banners, turn rail, and menu headings are sticky). Read from source, not from watching a
  long conversation, which was impossible without a provider; `ui-5-chat-transcript` must confirm.
- Found that the plan's "three separate controls" composer gap is already closed (`ModelSeat` exists), and
  the plan's focus ring "offset 2px" differs from the reference (2px ring, no offset on chips); both recorded.
- StackSpirit captures are the mock web build, not native Tauri.

Gates: report, owns_respected (only `docs/UI-PARITY-AUDIT.md` plus this report), secret_scan (no tokens or
URLs added), review: left to the supervisor.
