---
job: ss-195-harness-chat-local-decision
owns: ["docs/HARNESS-CHAT.md"]
must_not_touch: ["everything else"]
needs_done: []
gates: ["report", "owns_respected", "secret_scan", "review"]
done_when: "report has status: done and every gate passes"
---

# Record the Setup / Local-chat decision in the harness-chat design

## Context
The owner answered question `01M8H7KBFG1BFDS4J9YAWX2TJ6`:

> **A — keep the Setup Assistant on OpenCode and add a separate app-owned Local chat
> entry for ACP harnesses.**

That decision follows `docs/HARNESS-CHAT.md` §4.5/§6: ACP's `session/new` carries only
`cwd` and `mcpServers`, so it cannot carry the app-owned `SETUP_SYSTEM_PROMPT`; the Setup
session must stay OpenCode and never be relabeled as a generic harness chat.

The doc still phrases this as a choice ("prefer Setup only if ACP proves a channel;
otherwise add a minimal Local chat"). The owner has now chosen. The companion
implementation is a separate job; nothing is live yet.

## Goal
Record the decision and the resulting target split without claiming the Local chat or ACP
chat works.

## Deliverables
1. Status header / §0: state that Setup is permanently OpenCode in this design, and that
   ACP chat targets a separate app-owned **Local chat** entry. The owner decision date and
   question id are enough; no long restatement.
2. §2 session table: make the Setup row explicit ("OpenCode only; the setup prompt never
   moves to a harness") and add a Local chat row (app-owned, ACP-eligible, absent until
   the companion job lands). Keep VOWP `global`/`project` rows unchanged.
3. §3 selection model: the chat default applies to **new Local chats**, not the Setup
   assistant. Existing setup sessions never move. Keep the VOWP boundary.
4. §4.5: replace the "prefer Setup if ACP proves a channel" paragraph with the decision:
   Setup stays OpenCode; a harness adapter must not back `ChatSessionId::Setup` or receive
   the setup prompt; the Local chat is the only harness target.
5. §6 status: note that Setup stays OpenCode and the Local chat entry is the remaining
   companion slice; keep Phase 2 "wired, owner-run unproven" and do not claim ACP chat.
6. Do not touch any other file.

## Constraints
- Owns `docs/HARNESS-CHAT.md` only.
- Docs only; no code, Tauri, bridge, UI, registry or handoff changes.
- Do not claim the Local chat exists, that ACP backed a real turn, or that owner-run
  checks passed.
- No secrets, hostnames, ports, paths or native ids.

## Verification
- `node scripts/check-doc-links.mjs`
- `bash scripts/check-public-readiness.sh`
- `git diff --stat` shows only `docs/HARNESS-CHAT.md`.
- Record the exact commands and results.

Commit on `job/ss-195-harness-chat-local-decision`; never push.

