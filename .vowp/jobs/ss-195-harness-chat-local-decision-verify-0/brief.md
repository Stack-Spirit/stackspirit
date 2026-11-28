---
job: ss-195-harness-chat-local-decision-verify-0
owns: []
must_not_touch:
- everything else
needs_done: []
gates:
- report
done_when: 'report has status: done and every gate passes'
---
You are the verifier for job ss-195-harness-chat-local-decision-verify-0 of project stackspirit. The original brief is at .vowp/jobs/ss-195-harness-chat-local-decision/brief.md.
The job worktree is /home/dev/stackspirit-wt/ss-195-harness-chat-local-decision. The change under review: `git diff main...job/ss-195-harness-chat-local-decision` (1 file(s): docs/HARNESS-CHAT.md)
Gate evidence for this attempt:
- gate 0 passed: report has all required fields
- gate 1 passed: ownership respected
- gate 2 passed: 0 secret hit(s)
Judge only against evidence and the brief; run the commands yourself; do not edit files.
Use the write tool to write the report file at /home/dev/stackspirit-wt/ss-195-harness-chat-local-decision/.vowp/jobs/ss-195-harness-chat-local-decision-verify-0/report.md; do not only print it in chat.
The report needs front-matter `job`, `status: done`, `branch`, `commits`, `tests`, `verdict: pass|fail` and `findings`.
`tests:` must be a single string (for example `cargo test …: 15 passed, 0 failed`) or a map with `command`, `passed` and `failed`. Never write `tests:` as a YAML list. When you ran multiple commands, put them all in the one string, or use the map form for the main command and put the rest in the report body.
`findings` is a YAML list of strings, one string per finding; each string names the file, command, expected and actual. Do not use YAML maps/objects for findings. Use `findings: []` when the verdict is pass.
Report `status: done` when you finished judging.
Job: ss-195-harness-chat-local-decision-verify-0