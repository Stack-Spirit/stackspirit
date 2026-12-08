---
job: ss-258-send-404-diagnosis
status: done
branch: job/ss-258-send-404-diagnosis
commits: ["f43640ef"]
tests: "fmt, clippy -D warnings, cargo test -p spirit-core --no-fail-fast (44 result lines ok, 0 FAILED); ui typecheck + 694 vitest pass"
---

# ss-258 report

## Findings (important caveat)
I have no access to the owner's machine, so I could **not** capture the diagnostic line for the
failing send, and I cannot state the exact operation/path that returned 404 there. What the code
shows: the only requests a global send makes are `GET /session/{id}` (lookup) and
`POST /session/{id}/message` (carrying `variant`, plus `model` for engine-backed chats). The lookup
returns 200 per the owner, so the 404 most likely came from the **message POST** (the selection
`variant`/`model` it carries), which `map_http_status` mislabelled `session_lost`. This is a
hypothesis until the owner runs with the diagnostic below.

To capture it: launch the app with `STACKSPIRIT_CHAT_DIAG=1`, send `hello`, then read
`$TMPDIR/stackspirit-chat-diag.log` (`/tmp/...` on Linux). A line looks like
`chat_request op=message method=POST path=/session/ses_x/message status=404 session=ses_x`
(format verified by unit test; host, port, query, bodies, tokens are never written; file capped at 64 KiB).

## Changes
- `engine/chat/diag.rs`: opt-in, bounded, secret-free per-request diagnostic (op, method, host-less path, status, session id). Hooked in `Inner::request`.
- `local.rs`: a 404 on the message POST now re-checks `GET /session/{id}`. If the session is gone, the existing adoption/`session_lost` path applies. If it still exists, the turn is retried once without `model`/`variant` (session default); a second 404 yields typed `model_unavailable` instead of `session_lost`.
- Test `a_selection_404_on_a_live_session_falls_back_to_the_default_not_session_lost` (fake server gained a `reject_selection` flag). Existing tests cover lookup-404 adopt and 404-with-no-live-session `session_lost`.
- `ChatView.tsx`: "Set up a model" is no longer shown when the view carries a model.

## Not done / deviations
- Model/provider/config endpoints: the chat transport does not call any (selection goes through the engine adapter, not this HTTP path), so there was no separate model-patch 404 to map; the message-selection case above is the one covered.
- Empty state: `view_for` already reads the engine catalog on every view (take over, attach, open). I tried warming the engine catalog on take over/attach, but that violates the tested invariant that orchestrator sessions never start the bundled engine (`PanicEngine`), so I reverted it. The UI guard is the fix; if the owner still sees an empty list, the cause is the engine catalog being empty before the engine has run, which needs a separate decision.
- A first full test run showed `byok_live_sidecar` failing (live sidecar, readiness timeout); it passed in the later run, so I treat it as flaky/environmental.
- Ran `npm ci --ignore-scripts` locally to run UI gates (node_modules is untracked).
