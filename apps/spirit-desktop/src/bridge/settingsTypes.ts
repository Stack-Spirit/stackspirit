/**
 * Wire types for the Settings overhaul commands (`scan_clis`, `list_harness_mcps`,
 * `toggle_harness_mcp`). They mirror `spirit-core::clis` and `spirit-core::harness_mcp`.
 * No field ever carries a token, env/header value, path or raw CLI output.
 */
import type { HarnessTarget } from "@stackspirit/ui";

export type CliAuthStatus = "signed_in" | "not_signed_in" | "unknown" | "not_installed";

export interface CliScanEntry {
  id: string;
  installed: boolean;
  version: string | null;
  auth: CliAuthStatus;
}

export interface CliScanReport {
  target: HarnessTarget;
  clis: CliScanEntry[];
  /** True when the overall deadline cut the scan short. */
  timed_out: boolean;
}

export interface UnifiedCliEntry {
  id: string;
  local: CliScanEntry | null;
  remote: CliScanEntry | null;
}

export interface UnifiedCliReport {
  clis: UnifiedCliEntry[];
  timed_out: boolean;
}

export type HarnessConnection = "local" | "remote" | "both" | "disconnected";
export type ConnectionScope = "both" | "local" | "remote";

export interface HarnessConnectionEntry {
  id: string;
  connection: HarnessConnection;
  pinned: boolean;
}

export type McpTransport = "stdio" | "http" | "sse";

export interface McpServerView {
  name: string;
  transport: McpTransport;
  command: string | null;
  args: string[];
  /** URL without userinfo, query or fragment. */
  url: string | null;
  env_keys: string[];
  header_keys: string[];
  enabled_harnesses: string[];
}

export interface McpHarnessView {
  harness_id: string;
  label: string;
  config_present: boolean;
  servers: string[];
}

export interface McpInventory {
  target: HarnessTarget;
  servers: McpServerView[];
  harnesses: McpHarnessView[];
  warnings: string[];
}

/** The three-state card status every harness probe resolves to. */
export type HarnessCardStatus = "ready" | "installed_needs_signin" | "not_installed";
export type HarnessCapability = "orchestrator_and_workers" | "workers_only";

/** New fields the probe adds next to the existing `HarnessProbe` fields. */
export interface HarnessProbeCardFields {
  status: HarnessCardStatus;
  capability: HarnessCapability;
  /** Lower sorts first: claude-code, codex, cursor, antigravity, opencode, gemini-cli, grok-build. */
  popularity_rank: number;
  /** True when readiness came from the bundled engine rather than a sign-in probe. */
  bundled: boolean;
}

export interface ToggleHarnessMcpInput {
  target: HarnessTarget;
  harness_id: string;
  server_name: string;
  enabled: boolean;
  source_harness_id?: string;
}
