---
job: ss-260-v2-prompt-route
status: done
branch: job/ss-260-v2-prompt-route
commits: ["9a040781", "cd81b1f8"]
tests: "fetch-engine ok; cargo fmt --check ok; clippy --workspace --all-targets -D warnings ok; cargo test -p spirit-core all pass; npm typecheck + vitest (76 files, 698 tests) pass"
---

# ss-260: v2 `prompt` route, no model on send

## Changes
- `local.rs`: when `api_prefix` is true (OpenCode 2.x), a turn is `POST /api/session/<native>/prompt` with `{ id, text, files? }` (`prompt_body_from_message`; no model, variant or `parts`). 1.x hosts keep `/session/<id>/message`. A 404 on the prompt route does session lookup only (lost session → session-lost; live → engine error), never the model-selection retry. The adoption/one-retry behaviour and diagnostic are unchanged.
- Orchestrator sends drop the `variant` (and never carried a `model`); only setup/engine-backed chats keep their variant.
- `diag.rs`: `POST /session/<id>/prompt` classifies as `op=prompt`.
- `ChatView.tsx`: orchestrator seat is display-only (`onSelectModel` not wired, so no `setModel` call); send strips `variant` for orchestrators; `chat_model_gated` errors get the title "The orchestrator owns its model" instead of "The host changed before the action finished", with the `chat_model_gated:` prefix stripped and the hint kept.

## New / changed tests
- `v2_send_uses_the_prompt_route_with_text_and_never_patches_a_model` (path `/api/session/<id>/prompt`, body `{text,id}`, no model/variant/parts, no PATCH/PUT, no `/message` POST)
- `opencode_2x_api_prefix_is_detected_and_applied_to_every_call` (now expects `/prompt`)
- `global_endpoint_attaches_and_sends_to_the_reported_native_session` (v1 still `/session/<id>/message`)
- `explicit_model_change_on_an_orchestrator_is_still_gated`
- `an_orchestrator_send_carries_no_variant_so_no_selection_retry_is_needed` (replaces the old selection-404 test)
- `diag::tests::lines_name_the_operation_without_host_query_or_body` (asserts `prompt`)
- UI: `sends on an orchestrator without a model call or a variant`; `shows the reported model display-only for an orchestrator, with no model picker`

Diagnostic line for a successful v2 send (the log records the unprefixed path):
`chat_request op=prompt method=POST path=/session/ses_e14898…/prompt status=200 session=ses_e14898…`

## Notes
- The fake v2 server now 404s `POST /message` and validates `{text}` on `/prompt`.
- Not verified against a live OpenCode 2.x server. `files` uses `{uri, name}` per `prompt-input.ts`; the v2 prompt has no system-prompt field, so the orchestrator system prompt is not carried on that route.
- The generic `conflict` title in `bridge/errors.ts` (outside `owns`) is unchanged; the copy fix is in `ChatView.tsx`.
- `npm ci --ignore-scripts` was run in the worktree to run the UI gates (node_modules only, not committed).
