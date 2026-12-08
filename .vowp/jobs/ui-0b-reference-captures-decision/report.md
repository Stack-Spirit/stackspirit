---
job: ui-0b-reference-captures-decision
status: done
branch: job/ui-0b-reference-captures-decision
commits:
  - 25c06e62
tests: no gates listed in the brief; ran node scripts/check-doc-links.mjs (PASS, 372 files); token grep over docs/scripts clean
---
Decision for the failed `ui-0b-reference-captures`: its content was correct and inside `owns`; it failed
only because its own report files under `.vowp/jobs/` were outside `owns`, while the report gate requires
them (fix-1 and fix-2 contradicted each other). Resolution: take only the owned files from
`job/ui-0b-reference-captures` (audit §2, four PNGs, `scripts/ui-parity-capture.mjs`, the
`umask 077` change in `ui-parity-reference.sh`) and commit them here. Its report files are left behind.

Captures: DeepSeek Harness web light and real dark (`prefers-color-scheme`), plus StackSpirit mock web
light and dark. Not captured: native Tauri, and chat/settings/model-menu surfaces (no provider configured).

For the supervisor: consider exempting `.vowp/jobs/<id>/report.md` from the OwnsRespected gate so that
this conflict does not recur. The old branch `job/ui-0b-reference-captures` should not be merged.
