# Universal Sessions & Single-Connection Home Chat

Status: shipped 2026-12-07, with hermetic E2E tests in `spirit-core` and `stackspirit-cli` that exercise the contract against fakes. Real Home/Desktop/VPS behavior (a real `opencode serve`, real Desktop IPC, a real VPS repo, packaging) is **owner-run and still pending**; see [`OWNER-VERIFICATION.md`](OWNER-VERIFICATION.md) §4.13.

Universal Sessions let an orchestrator conversation move seamlessly across surfaces — Desktop Chat, terminal/SSH, MCP clients (`opencode`, `claude-desktop`), and Home-hosted orchestrators — while preserving one canonical home session log, one active writer lease, Hindsight Brain memory, and a single-connection Home transport.

## 1. Lease, Takeover, and Bounded Resume

- **Single active writer:** Each session has at most one active writer lease (`owner`, `epoch`, `surface_id`, `surface_kind`). Non-owners are read-only until they take over.
- **1-call bounded `session_resume`:** Calling `session_resume` with `takeover: true` and `turns: N` atomically acquires the lease (when idle) and returns a bounded context payload (`context.turns`, `context.summary_of_earlier`, `context.open_items`, `context.truncated`, `brain`, `is_owner`) without leaking surface tokens.
- **2-step `stop_active` takeover:** If another surface currently has an active running turn, `session_resume(takeover: true)` refuses with a prompt to pass `stop_active: true`. Calling `session_resume(takeover: true, stop_active: true)` aborts the active turn, waits for it to settle, and transfers ownership.
- **Turn-pair `session_append`:** MCP surfaces record `(user_text, assistant_text)` pairs in one call with `idempotency_key` deduplication (`duplicate: true` on replay).
- **Clean handoff capsules:** `orchestrator_move` (with `hand_off: true`), `session_release`, and `session compact` generate structured handoff capsules that exclude transient ownership-conflict notices.

## 2. Hindsight Brain Sync & Auto-Extraction

- **Model picker sync:** `stackspirit brain model default` initializes the Brain model to `opencode/big-pickle` and writes the managed Hindsight profile (`~/.hindsight/profiles/stackspirit.env` with `managed-by: stackspirit`). `stackspirit brain model set <id>` updates it, `show` inspects it, and `local-only` switches to `local_only` mode and removes the managed profile.
- **Auto-extract on handoff and compaction:** Both `session compact` and `orchestrator_move(hand_off: true)` trigger Brain extraction so decisions and facts are recallable via `stackspirit brain recall <query>`, with secret values redacted before storage.

## 3. Single-Connection Home Chat (`HomeTransport`)

- **Loopback bridge over the single agent connection:** By contract, Home-hosted OpenCode orchestrators (`location: "home"`) are never dialed directly from the Mac and never fall back to the bundled local engine. Instead, `LocalChatProvider` attaches through `HomeBridgeAttach` (backed by the single-connection `HomeTransport` loopback bridge with `X-StackSpirit-Bridge-Token` authentication).
- **Capabilities over the bridge:** The contract (as exercised against a fake bridge/server) supports live SSE text streaming (`message.updated` / `message.part.updated` / `session.idle`), image attachments on `POST /session/{id}/message`, mid-turn abort (`POST /session/{id}/abort`), and automatic reconnect catch-up from the Home session log (`stackspirit session tail` / `/session/{id}/message`).
- **Typed unreachable gate:** When the bridge is unreachable, `attach` returns a typed `Gate` error (`chat_home_unreachable`) rather than silently falling back to a local session.
- **Park on Home:** `stackspirit orchestrator move --home --keep-running` (and the Desktop UI **Park on Home** action) moves an orchestrator to Home while keeping it running and preserving placement capabilities.

## 4. Harness Capabilities & Workspace MCP Tools

(Behavior below is covered by hermetic tests; real VPS repos and real harnesses are owner-pending, §4.13 UC5/UC6.)

- **`harness_capabilities`:** Both the MCP `harness_capabilities` tool and `spirit_core::harnesses::harness_capability_matrix()` expose per-harness `placement`, `remote_chat_mode` (`native_http_sse` for OpenCode, `mcp_surface_only` for Claude Desktop), and capability flags (`streaming`, `stop_mid_turn`, `image_attachments`, `survives_laptop_sleep`).
- **Read-only workspace tools:** MCP exposes `workspace_list`, `workspace_read`, and `workspace_grep` scoped to the project workspace, blocking `.env`/secret files and path traversal (`..`) outside the workspace root.
- **`orchestrator_move`:** MCP `orchestrator_move` hands off and releases the surface lease when moving an orchestrator to `home` or a target node.

## 5. Automated Tests and Owner Verification

These suites are hermetic: they prove the contract against fakes, not a real `opencode serve`, real Desktop IPC, a real VPS repo, or packaged builds. Live checks are owner-run and **NOT RUN**: [`OWNER-VERIFICATION.md`](OWNER-VERIFICATION.md) §4.13.

- CLI & MCP E2E suite: [`runtime/crates/stackspirit-cli/tests/mcp_handoff.rs`](../runtime/crates/stackspirit-cli/tests/mcp_handoff.rs) (`universal_sessions_e2e` module)
- Desktop core & HomeTransport E2E suite: [`crates/spirit-core/tests/universal_sessions_e2e.rs`](../crates/spirit-core/tests/universal_sessions_e2e.rs)
