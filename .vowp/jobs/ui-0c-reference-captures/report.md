---
job: ui-0c-reference-captures
status: done
branch: job/ui-0c-reference-captures
commits: ["25c06e62"]
tests: "node scripts/check-doc-links.mjs: PASS (374 files)"
---

# Report

- Cherry-pick of `8e053e71` became empty: commit `25c06e62` (already in this branch's base) lands the same
  content (`git diff 8e053e71 HEAD -- docs scripts` is empty). I skipped the empty pick; no new feature commit was needed.
  Old report commits were not picked.
- Capture set exists in `docs/ui-parity/reference/` (light+dark for dsh and ss-mock). No regeneration needed.
- SHA-256:
  - dsh-light  293925dd5444c920b049120cebc06420f87c755423cb0ec7c30de96372c1103a
  - dsh-dark   700bf7108ae6259e4970dbbe0a4612ff9be5a35b8cbfbb0952b90d4abeba893f (differs)
  - ss-light   47790c8d1a0ac1226573315220f8ce6e3b552527dfda05b412c3e8429e9a0fc1
  - ss-dark    102342ef6feab1f3e7696523713d5eabac245996361b36796f39eb129a000f4a (differs)
- `scripts/ui-parity-capture.mjs` removes a dark file whose sha256 equals light (lines 63, 87).
- `docs/UI-PARITY-AUDIT.md` documents `dsh web` + headless Chromium, no Xvfb/VNC, the file index, and the not-captured limits.
