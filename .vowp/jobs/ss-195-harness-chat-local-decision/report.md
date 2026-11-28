---
job: ss-195-harness-chat-local-decision
status: done
branch: job/ss-195-harness-chat-local-decision
commits: [be69a38]
tests: "check-doc-links PASS; check-public-readiness FAIL on 4 pre-existing findings outside owned file (0 in HARNESS-CHAT.md)"
---

# Report

Edited only `docs/HARNESS-CHAT.md`:
- Header: decision note (owner, 2026-11-28, question `01M8H7KBFG1BFDS4J9YAWX2TJ6`, option A); Setup permanently OpenCode, ACP chat targets a separate Local chat entry; `ss-188` Setup routing noted as superseded, to be reconciled by the companion job.
- §0: decision bullet; default applies to new Local chats.
- §2: Setup row now "OpenCode only"; new Local chat row (app-owned, ACP-eligible, absent until companion job). VOWP rows unchanged.
- §3.2: default applies to new Local chats, existing setup sessions never move. §3.4 table row renamed to "Local chat on an ACP orchestrator (not built yet)" (needed for consistency).
- §4.5: replaced the "prefer Setup" paragraph with the decision (no harness adapter backs `ChatSessionId::Setup` or gets the setup prompt).
- §6: Setup stays OpenCode; Local chat is the remaining companion slice; Phase 2 stays "wired, owner-run unproven"; no ACP chat claimed.

## Verification
- `node scripts/check-doc-links.mjs` → PASS (348 files, all links resolve).
- `bash scripts/check-public-readiness.sh` → exit FAIL, 4 blocked findings, all email-pattern hits in other files (`crates/spirit-core/tests/tools.rs`, `docs/STRATEGY.md` x2, `packages/spirit-ui/.../cliMcpConnect.test.tsx`); none in `docs/HARNESS-CHAT.md`. Not in `owns`, so not touched; needs owner/supervisor attention.
- `git diff --stat` (pre-commit): only `docs/HARNESS-CHAT.md`, 25 insertions, 11 deletions.
