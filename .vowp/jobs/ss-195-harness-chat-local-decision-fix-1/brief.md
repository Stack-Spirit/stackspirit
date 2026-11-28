---
job: ss-195-harness-chat-local-decision-fix-1
owns:
- docs/HARNESS-CHAT.md
must_not_touch:
- everything else
needs_done: []
gates:
- report
done_when: 'report has status: done and every gate passes'
---
Job ss-195-harness-chat-local-decision failed its checks (round 1 of 2). Findings:
1. docs/HARNESS-CHAT.md:929-932 (command: grep -n "Prefer the setup assistant" docs/HARNESS-CHAT.md): expected the pre-decision choice to be removed and the Phase 2 target to name the app-owned Local chat as the only harness target; actual text still says "Prefer the setup assistant only if ACP proves a channel for the app-owned SETUP_SYSTEM_PROMPT; otherwise add a minimal app-owned Local chat entry in a companion job", contradicting the §4.5 decision and the brief goal.
2. docs/HARNESS-CHAT.md:180 (command: git diff main...job/ss-195-harness-chat-local-decision): expected the Local chat row under "Harness-backed now?" to say No/not yet because the entry is absent until the companion job lands; actual answer is "Yes, ACP-eligible, when the selected adapter is ready" in the same row that says "Absent until the companion job lands", which reads as claiming a harness-backed Local chat now.
3. docs/HARNESS-CHAT.md:52-53 (command: grep -n "ACP Setup sessions now route" docs/HARNESS-CHAT.md): expected §0 to qualify the current ss-188 routing as superseded by the recorded decision, as the header does, so §0 does not read as both Setup-routes-to-ACP and Setup-stays-OpenCode; actual §0 still states that ACP Setup sessions now route to the adapter with no superseded qualifier.
Fix exactly these problems in the same worktree, re-run the failing commands, commit, and update .vowp/jobs/ss-195-harness-chat-local-decision-fix-1/report.md. Do not widen scope.