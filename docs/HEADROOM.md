# Headroom

Status: **implemented in the working tree; owner evidence pending.** Provider traffic is **not
yet routed** through Headroom, so no compression or token savings are claimed.

Headroom is the external `headroom-ai` context-compression sidecar. StackSpirit manages it but
**never bundles it** in the app.

## What is implemented

(`runtime/crates/stackspirit-core/src/headroom/mod.rs`)

- **Install** with `uv tool install headroom-ai` (needs `uv`; idempotent).
- **Proxy** `headroom proxy --mode cache --host 127.0.0.1 --port 8787`: loopback only, never a
  public interface. `--mode cache` is meant to keep prior turns byte-faithful for provider
  prompt-cache hits.
- **Compressors**: the deterministic `SmartCrusher` (JSON) and `CodeCompressor` (code).
- **Config** at `<home>/headroom/config.json` (`enabled`, `port`, `compressors`); default off.
- **Fail-open route decision** (`Headroom::route`): a `/health` probe with a 250 ms budget; the
  proxy base URL is returned only when enabled and healthy, otherwise `None` means bypass to the
  provider. A down, absent or slow sidecar must never fail or stall a call.

## Routing is not wired

`Headroom::route` has no caller in the landed tree, and `ROUTE_WIRED` is `false`. Therefore
`routing` in the status is always `false`, even when Headroom is enabled, installed and
healthy. Provider traffic is not yet routed; the desktop card reads
**`Configured · not routing`** in that state. Do not read `tokens_saved` as evidence of
savings until a routing slice lands and the owner verifies it.

## CLI

`stackspirit headroom status|install|enable|disable|stats`; add the global `--json` for the
typed status document.

| Command | Effect |
|---|---|
| `status` | enabled / installed / healthy / routing, mode, port, compressors, `tokens_saved`, `compression_ratio` |
| `install` | `uv tool install headroom-ai`, then status |
| `enable` | persists `enabled`, starts the loopback proxy if installed and not up; a start failure is not an error |
| `disable` | persists `enabled: false`; the proxy process is left running for you to stop |
| `stats` | same document as `status` |

Plain output is one line: `headroom: enabled=… installed=… healthy=… routing=… mode=… tokens_saved=… compression_ratio=…`.

## Desktop

(`packages/spirit-ui/src/next/GeneralSettings.tsx`, `ComposerStats.tsx`)

- **Settings → General → Context Compression (Headroom)** card: a status chip, an On/Off switch
  and an `Install` (or `Refresh`) button. Install runs only on click. After every action the
  card re-reads the typed status.
- Chip states: `Active`, `Ready · no traffic yet`, `Configured · not routing`,
  `Bypassed / Not installed`, `Disabled`. `Active` needs `routing` plus positive `tokens_saved`.
- The **token savings** row and the **composer savings line** (`Headroom: N tok saved · Cache
  Mode`) appear only in the `Active` state. With routing unwired they should not appear.
- The bridge exposes `headroomStatus`, `headroomToggle` and `headroomInstall`.

## Unverified (owner-run)

Install, proxy health, killed/slow-sidecar behavior and savings numbers have not been run
against a real `headroom-ai`. A preview or `MockBridge` state is not real sidecar evidence.
Run [`OWNER-VERIFICATION.md` §4.12](OWNER-VERIFICATION.md#412-headroom-owner-checks-currently-unexecuted)
(`HR1`–`HR5`); every item is **NOT RUN** until you record a result.

## Security

The proxy binds `127.0.0.1` only. No API key or token is read, stored or displayed by the
Headroom card or CLI output.
