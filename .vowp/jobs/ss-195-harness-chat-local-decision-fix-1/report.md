---
job: ss-195-harness-chat-local-decision-fix-1
status: done
branch: job/ss-195-harness-chat-local-decision
commits: [ab3f64a]
tests: grep -n "Prefer the setup assistant" docs/HARNESS-CHAT.md returns no match; docs-only change
---

Fixed the three findings in docs/HARNESS-CHAT.md:
1. Phase 2 target now names the app-owned Local chat as the only harness target.
2. Local chat row says "No, not yet" until the companion job lands.
3. §0 marks current ACP Setup routing as superseded by the recorded decision.
