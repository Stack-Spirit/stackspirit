---
job: ss-195-harness-chat-local-decision-verify-0
status: done
branch: job/ss-195-harness-chat-local-decision
commits: [be69a38]
tests: "node scripts/check-doc-links.mjs: PASS (348 files, all relative links resolve); bash scripts/check-public-readiness.sh: exit 1, 4 pre-existing personal-email findings outside docs/HARNESS-CHAT.md (0 in the owned file); git diff --stat main...job/ss-195-harness-chat-local-decision: only docs/HARNESS-CHAT.md; git diff --check: clean"
verdict: fail
findings:
  - 'docs/HARNESS-CHAT.md:929-932 (command: grep -n "Prefer the setup assistant" docs/HARNESS-CHAT.md): expected the pre-decision choice to be removed and the Phase 2 target to name the app-owned Local chat as the only harness target; actual text still says "Prefer the setup assistant only if ACP proves a channel for the app-owned SETUP_SYSTEM_PROMPT; otherwise add a minimal app-owned Local chat entry in a companion job", contradicting the §4.5 decision and the brief goal.'
  - 'docs/HARNESS-CHAT.md:180 (command: git diff main...job/ss-195-harness-chat-local-decision): expected the Local chat row under "Harness-backed now?" to say No/not yet because the entry is absent until the companion job lands; actual answer is "Yes, ACP-eligible, when the selected adapter is ready" in the same row that says "Absent until the companion job lands", which reads as claiming a harness-backed Local chat now.'
  - 'docs/HARNESS-CHAT.md:52-53 (command: grep -n "ACP Setup sessions now route" docs/HARNESS-CHAT.md): expected §0 to qualify the current ss-188 routing as superseded by the recorded decision, as the header does, so §0 does not read as both Setup-routes-to-ACP and Setup-stays-OpenCode; actual §0 still states that ACP Setup sessions now route to the adapter with no superseded qualifier.'
---

# Verification

Change under review: `git diff main...job/ss-195-harness-chat-local-decision` (commit
`be69a38`), one file: `docs/HARNESS-CHAT.md`, 25 insertions, 11 deletions. No working-tree
changes were present.

## Commands run

- `node scripts/check-doc-links.mjs` -> PASS, 348 files, all relative links resolve.
- `bash scripts/check-public-readiness.sh` -> exit 1, 4 blocked personal-email findings in
  `crates/spirit-core/tests/tools.rs`, `docs/STRATEGY.md` (twice) and
  `packages/spirit-ui/src/test/next/cliMcpConnect.test.tsx`. None are in
  `docs/HARNESS-CHAT.md` and none are in this job's diff; the file is outside this job's
  `owns`, so this is a pre-existing repo condition, not a regression from this change.
- `git diff --stat main...job/ss-195-harness-chat-local-decision` -> only
  `docs/HARNESS-CHAT.md`.
- `git diff --check main...job/ss-195-harness-chat-local-decision` -> clean.
- `git diff --name-only` -> only `docs/HARNESS-CHAT.md`.
- `grep -n` checks for the pre-decision choice text and for the Setup/Local chat rows.

Gate evidence confirmed: gate 0 report fields present, gate 1 ownership respected (one
owned file), gate 2 no secret hits. The added lines contain no secret, hostname, port,
path or native id.

## Deliverables

1. Header/§0 decision: recorded with the owner date and question id
   `01M8H7KBFG1BFDS4J9YAWX2TJ6`; Setup is permanently OpenCode and ACP chat targets the
   separate Local chat. Met, apart from the §0 current-state sentence noted in findings.
2. §2 table: Setup row is explicit ("OpenCode only; the setup prompt never moves"), a
   `local` row was added, `global` and `project` rows are unchanged. Mostly met; the
   Local chat row's "now" answer is inconsistent with its "absent" text.
3. §3: default applies to new Local chats, never Setup; existing setup sessions never
   move; VOWP boundary kept. Met.
4. §4.5: the old proven-channel paragraph is replaced by the decision that no harness
   adapter backs `ChatSessionId::Setup` or receives the setup prompt, and the Local chat
   is the only harness target. Met.
5. §6 status: Phase 2 remains "Wired, owner-run unproven"; Setup stays OpenCode; the
   Local chat is listed as the remaining companion slice; no ACP chat is claimed. The
   status table is met, but the Phase 2 plan text below it still presents the old choice
   between Setup and Local chat, so the target split is recorded inconsistently.
6. Only `docs/HARNESS-CHAT.md` changed. Met.

## Why fail

The brief's context says the doc still phrased the target as a choice ("prefer Setup only
if ACP proves a channel; otherwise add a minimal Local chat") and that the owner has now
chosen. The §4.5 instance was replaced, but the same choice survives verbatim in the
Phase 2 plan at lines 929-932. A reader of the companion-job section would still see
Setup as a harness target option, which contradicts the recorded decision and the brief
goal. The Local chat row's "Harness-backed now? Yes" is a smaller version of the same
inconsistency because the row is documented as not existing yet.

The pre-existing public-readiness email findings do not affect this verdict; they are
outside the owned file and outside this diff.
