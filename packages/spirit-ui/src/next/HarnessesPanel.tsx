import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type FormEvent,
} from "react";

import { toSpiritError, type SpiritError } from "../bridge/errors";
import type {
  HarnessesSurface,
  SpiritBridge,
} from "../bridge/SpiritBridge";
import type {
  EngineStatus,
  HarnessAuthMode,
  HarnessCardStatus,
  HarnessConnectStarted,
  HarnessListView,
  HarnessManifest as WireHarnessManifest,
  HarnessProbe,
  HarnessProbeReport,
  HarnessProtocol,
  HarnessTarget,
  ConnectionScope,
  HarnessConnectionEntry,
  KeyStatus,
  ModelChoice,
} from "../bridge/wire";
import { engineProviders, providerLabel, providerOptions } from "../domain/engine";
import {
  AUTH_MODE_LABELS,
  buildOpenCodeCatalog,
  filterProviders,
  type ProviderEntry,
  sortProviders,
} from "../domain/providerCatalog";
import { Dialog, EmptyState, MenuGroup, Row, ScrollRegion } from "../ui";
import { HarnessLoginTerminal } from "./HarnessLoginTerminal";
import { BrandIcon, MachineIcon } from "./HarnessIcons";

const PROVIDER_GROUPS: { state: ProviderEntry["state"]; label: string }[] = [
  { state: "connected", label: "Connected" },
  { state: "available", label: "Available" },
  { state: "unavailable", label: "Unavailable" },
];

/**
 * The explicit capability split from `spirit_core::harnesses::HarnessSurface`.
 *
 * `bridge/wire.ts` is outside this panel's ownership, so the panel keeps a local
 * widening of the wire manifest. The extra field is optional: an older bridge that does
 * not send it falls back to `supports_embedded_chat`.
 */
export type HarnessSurface = "orchestrator_and_workers" | "workers_only_terminal";

/** A wire manifest plus the explicit harness surface when the host reports it. */
export type HarnessManifest = WireHarnessManifest & {
  surface?: HarnessSurface;
  /** The harness's own ACP start argv (no shell). Built-ins may carry it from the host. */
  chat_argv?: string[];
};

// The panel consumes the bridge DTOs; it does not define them. Re-exported here so the
// existing panel tests and any callers keep their imports while every type has one home
// in `bridge/wire.ts` (and `HarnessesSurface` in `bridge/SpiritBridge.ts`).
export type {
  HarnessAuthMode,
  HarnessAuthState,
  HarnessBinaryState,
  HarnessConnectPlanView,
  HarnessConnectStarted,
  HarnessListView,
  HarnessProbe,
  HarnessProbeReport,
  HarnessProtocol,
  HarnessReadiness,
  HarnessTarget,
} from "../bridge/wire";
export type { HarnessesSurface } from "../bridge/SpiritBridge";

/** The bridge shape this panel needs; it stays a subset of `SpiritBridge`. */
export type HarnessesBridge = Pick<SpiritBridge, "kind" | "preview"> & {
  harnesses?: HarnessesSurface;
  /** Provider keys are managed through the engine; absent on a read-only bridge. */
  engine?: SpiritBridge["engine"];
  /** The embedded terminal that runs harness logins; absent on bridges without a PTY. */
  terminal?: SpiritBridge["terminal"];
  /** Persisted connection state (instant, never probes); absent on older bridges. */
  loadCachedHarnesses?: SpiritBridge["loadCachedHarnesses"];
  /** Re-probes every harness on both machines and persists the result. */
  probeHarnesses?: SpiritBridge["probeHarnesses"];
  /** Detaches a harness on both / This Mac / Server. */
  disconnectHarness?: SpiritBridge["disconnectHarness"];
};

export interface HarnessesPanelProps {
  /** Call all harness work through the bridge; the panel never invokes Tauri directly. */
  bridge: HarnessesBridge;
  /** True when a Home VPS is connected and can be probed over the existing SSH path. */
  homeConnected?: boolean;
  /** Display label for the connected Home VPS. */
  homeLabel?: string;
  /** Optional shortcut shown when no Home VPS is connected. */
  onRequestConnectServer?: () => void;
  /** Jump to chat with a pre-filled prompt (wired from Settings). */
  onOpenChat?: (prompt: string) => void;
}

type ProbeEntry =
  | { state: "loading" }
  | { state: "ready"; report: HarnessProbeReport }
  | { state: "error"; error: SpiritError };

/** A login running in the embedded terminal. */
interface LoginSession {
  manifest: HarnessManifest;
  target: HarnessTarget;
  started: HarnessConnectStarted;
  finished: boolean;
}

interface ConnectResult {
  name: string;
  target: HarnessTarget;
  started: HarnessConnectStarted;
}

interface FormState {
  id: string;
  name: string;
  binary: string;
  installCommand: string;
  authCommand: string;
  surface: HarnessSurface;
  protocol: HarnessProtocol;
  apiKey: boolean;
  subscription: boolean;
  tosNote: string;
  docsUrl: string;
  oauthPort: string;
  chatArgv: string;
}

const EMPTY_FORM: FormState = {
  id: "",
  name: "",
  binary: "",
  installCommand: "",
  authCommand: "",
  surface: "orchestrator_and_workers",
  protocol: "acp",
  apiKey: true,
  subscription: false,
  tosNote: "",
  docsUrl: "",
  oauthPort: "",
  chatArgv: "",
};

/** The default protocol for each surface: ACP for chat-capable, stock CLI for workers. */
function protocolForSurface(surface: HarnessSurface): HarnessProtocol {
  return surface === "workers_only_terminal" ? "cli-pty" : "acp";
}

/** The surface implied by a chosen protocol; `cli-pty` is always workers-only. */
function surfaceForProtocol(protocol: HarnessProtocol): HarnessSurface {
  return protocol === "cli-pty" ? "workers_only_terminal" : "orchestrator_and_workers";
}

function manifestSurface(manifest: HarnessManifest): HarnessSurface {
  return (
    manifest.surface ??
    (manifest.supports_embedded_chat
      ? "orchestrator_and_workers"
      : "workers_only_terminal")
  );
}

const ID_PATTERN = /^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/;

const PROTOCOL_LABELS: Record<HarnessProtocol, string> = {
  "opencode-http": "OpenCode HTTP",
  acp: "ACP",
  "stream-json": "Stream JSON",
  "codex-json": "Codex JSON",
  "cli-pty": "CLI (pty)",
};

function probeKey(id: string, target: HarnessTarget): string {
  return `${id}:${target}`;
}

function invalidInput(message: string): SpiritError {
  return { code: "invalid_input", message, hint: null, retryable: false };
}

function targetLabel(target: HarnessTarget, homeLabel: string): string {
  return target === "local" ? "Local · this Mac" : homeLabel;
}

export const HARNESSES_BANNER =
  "Orchestrate StackSpirit from any harness via the StackSpirit MCP, and run workers on any connected harness. Badges show which harnesses StackSpirit can also host directly as built-in orchestrators.";

export const ADD_HARNESS_PROMPT =
  "Help me add a coding harness to StackSpirit that is not in the Harnesses list. " +
  "Ask me for its name and the command that starts it, then work out its install command, " +
  "sign-in command and whether it speaks ACP or only runs in a terminal. " +
  "Propose a custom harness manifest (no keys or tokens in it) for me to confirm, " +
  "and tell me how to connect it to StackSpirit through the StackSpirit MCP.";

/** Popularity order; the host's `harness_popularity_rank` uses the same list. */
const HARNESS_POPULARITY = [
  "opencode",
  "claude-code",
  "codex",
  "cursor-cli",
  "antigravity",
  "gemini-cli",
  "grok-build",
];

/** A probe that never answers must not leave a card on "Checking…" forever. */
type TargetChoice = ConnectionScope;

const TARGET_LABELS: Record<TargetChoice, string> = {
  both: "Both",
  local: "This Mac",
  remote: "Server",
};

function scopeTargets(scope: TargetChoice, homeConnected: boolean): HarnessTarget[] {
  if (scope === "local") return ["local"];
  if (scope === "remote") return ["home_vps"];
  return homeConnected ? ["local", "home_vps"] : ["local"];
}

function connectedOn(
  connection: HarnessConnectionEntry["connection"],
  side: "local" | "remote",
): boolean {
  return connection === "both" || connection === side;
}

const PROBE_TIMEOUT_MS = 20_000;

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => {
      reject({
        code: "timeout",
        message: "The status check timed out.",
        hint: null,
        retryable: true,
      } satisfies SpiritError);
    }, ms);
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

function upsertKey(statuses: KeyStatus[], next: KeyStatus): KeyStatus[] {
  const rest = statuses.filter((status) => status.provider !== next.provider);
  return [...rest, next].sort((left, right) => left.provider.localeCompare(right.provider));
}

function providerKeyLabel(status: KeyStatus): string {
  if (status.state === "saved") {
    return status.last_checked_at !== null ? "Verified" : "Saved";
  }
  if (status.state === "invalid") return "Invalid key";
  if (status.state === "unverified") return "Unverified";
  return "Not connected";
}

const MAX_CHAT_ARGV_COUNT = 16;
const MAX_CHAT_ARGV_LEN = 128;
const CHAT_ARGV_FORBIDDEN = /[\s;|&$`><'"\\()]/u;

function hasControlChar(value: string): boolean {
  return [...value].some((ch) => {
    const code = ch.codePointAt(0) ?? 0;
    return code < 0x20 || code === 0x7f;
  });
}
const CHAT_ARGV_SECRET_PREFIXES = ["sk-", "sk_", "ghp_", "github_pat_", "xoxb-", "xoxp-", "akia", "aiza"];

/** True when the launch field applies: an ACP orchestrator harness. */
function showsChatArgv(form: Pick<FormState, "surface" | "protocol">): boolean {
  return form.surface === "orchestrator_and_workers" && form.protocol === "acp";
}

/** One argument per line; blank lines dropped, each argument kept exactly. */
function parseChatArgv(text: string): string[] {
  return text
    .split(/\r?\n/)
    .filter((line) => line.trim() !== "");
}

function validateChatArgv(args: string[]): SpiritError | null {
  if (args.length > MAX_CHAT_ARGV_COUNT) {
    return invalidInput(`Chat launch arguments allow at most ${MAX_CHAT_ARGV_COUNT} lines.`);
  }
  for (const arg of args) {
    if (arg.length > MAX_CHAT_ARGV_LEN) {
      return invalidInput(
        `Each chat launch argument must be at most ${MAX_CHAT_ARGV_LEN} characters.`,
      );
    }
    if (CHAT_ARGV_FORBIDDEN.test(arg) || hasControlChar(arg)) {
      return invalidInput(
        "Chat launch arguments must be shell-free: no spaces, quotes, operators or control characters. Put one argument per line.",
      );
    }
    const lower = arg.toLowerCase();
    if (arg.includes("-----BEGIN") || CHAT_ARGV_SECRET_PREFIXES.some((p) => lower.startsWith(p))) {
      return invalidInput(
        "Chat launch arguments must not contain secret material; keys belong in the key store or StackSpirit secret vault.",
      );
    }
  }
  return null;
}

function validateForm(form: FormState): SpiritError | null {
  const id = form.id.trim();
  if (!ID_PATTERN.test(id)) {
    return invalidInput(
      "ID must be 1-64 lowercase letters, digits or hyphens, starting and ending with a letter or digit.",
    );
  }
  if (!form.name.trim()) return invalidInput("Name is required.");
  if (!form.binary.trim()) return invalidInput("Binary is required.");
  if (!form.docsUrl.trim().startsWith("https://")) {
    return invalidInput("Documentation URL must start with https://.");
  }
  if (!form.apiKey && !form.subscription) {
    return invalidInput("Choose API key, subscription, or both.");
  }
  if (form.surface === "orchestrator_and_workers" && form.protocol === "cli-pty") {
    return invalidInput(
      "Orchestrator + Workers needs ACP, OpenCode HTTP, Stream JSON or Codex JSON; CLI (pty) is for the stock terminal worker view.",
    );
  }
  if (form.surface === "workers_only_terminal" && form.protocol !== "cli-pty") {
    return invalidInput(
      "Workers Only uses CLI (pty) in the stock terminal view; choose ACP for Orchestrator + Workers.",
    );
  }
  if (!form.tosNote.trim()) {
    return invalidInput("Describe the API-key versus subscription terms note.");
  }
  const port = form.oauthPort.trim();
  if (port) {
    const parsed = Number(port);
    if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65_535) {
      return invalidInput("OAuth callback port must be 1-65535.");
    }
  }
  if (showsChatArgv(form)) {
    return validateChatArgv(parseChatArgv(form.chatArgv));
  }
  return null;
}

function buildManifest(form: FormState): HarnessManifest {
  const authModes: HarnessAuthMode[] = [];
  if (form.apiKey) authModes.push("api_key");
  if (form.subscription) authModes.push("subscription");
  const port = form.oauthPort.trim();
  return {
    id: form.id.trim(),
    name: form.name.trim(),
    binary: form.binary.trim(),
    install_cmd: form.installCommand.trim(),
    auth_cmd: form.authCommand.trim(),
    surface: form.surface,
    protocol: form.protocol,
    supports_embedded_chat: form.surface === "orchestrator_and_workers",
    auth_modes: authModes,
    tos_note: form.tosNote.trim(),
    docs_url: form.docsUrl.trim(),
    oauth_callback_port: port ? Number(port) : null,
    builtin: false,
    ...(showsChatArgv(form) ? { chat_argv: parseChatArgv(form.chatArgv) } : {}),
  };
}

function cardStatus(probe: HarnessProbe): HarnessCardStatus {
  if (probe.status) return probe.status;
  if (probe.readiness === "ready") return "ready";
  if (probe.readiness === "auth_required" || probe.binary === "found") {
    return "installed_needs_signin";
  }
  return "not_installed";
}

/** One concise status line. Never more than a short phrase plus an optional version. */
function ProbeStatus({
  entry,
  bundled = false,
  onRetry,
}: {
  entry: ProbeEntry | undefined;
  bundled?: boolean;
  onRetry?: () => void;
}) {
  if (!entry || entry.state === "loading") {
    return <span role="status">Checking…</span>;
  }
  if (entry.state === "error") {
    return (
      <span className="nx-form__error">
        Check failed: {entry.error.message}
        {onRetry ? (
          <>
            {" · "}
            <button type="button" className="nx-btn nx-btn--quiet nx-btn--sm" onClick={onRetry}>
              Retry
            </button>
          </>
        ) : null}
      </span>
    );
  }
  const { probe } = entry.report;
  const status = cardStatus(probe);
  if (status === "ready") {
    return (
      <span>
        <strong>Ready</strong>
        {bundled ? " · bundled engine" : probe.version ? ` · ${probe.version}` : ""}
      </span>
    );
  }
  return <span>{status === "installed_needs_signin" ? "Sign-in needed" : "Not installed"}</span>;
}

/**
 * The provider keys OpenCode uses, nested inside the default OpenCode harness card.
 *
 * OpenCode is the overarching harness; DeepSeek, OpenRouter, Anthropic, OpenAI and
 * the rest are providers inside it. A key is write-only: it goes through
 * `engine.storeKey`, the draft is cleared immediately, and no notice or error ever
 * echoes it. Without an engine surface the card says so instead of pretending.
 */
function OpenCodeProviders({
  engine,
  localProbe,
  refreshToken = 0,
}: {
  engine?: SpiritBridge["engine"];
  localProbe?: ProbeEntry;
  /** Bumped after a harness sign-in re-probe so the engine catalog is re-read. */
  refreshToken?: number;
}) {
  const [query, setQuery] = useState("");
  const searchId = useId();
  const [status, setStatus] = useState<EngineStatus | null>(null);
  const [keys, setKeys] = useState<KeyStatus[]>([]);
  const [models, setModels] = useState<ModelChoice[]>([]);
  const [loading, setLoading] = useState(Boolean(engine));
  const [loadError, setLoadError] = useState<SpiritError | null>(null);
  // Layered popups: "Add provider" (search + list) opens "Connect <provider>" above it.
  const [addOpen, setAddOpen] = useState(false);
  const [keyFor, setKeyFor] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [removeId, setRemoveId] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<SpiritError | null>(null);
  const [reloadToken, setReloadToken] = useState(0);

  useEffect(() => {
    if (!engine) return;
    let cancelled = false;
    void (async () => {
      setLoading(true);
      setLoadError(null);
      try {
        const [nextStatus, nextKeys, nextModels] = await Promise.all([
          engine.status(),
          engine.keyStatus().catch(() => [] as KeyStatus[]),
          engine.models().catch(() => [] as ModelChoice[]),
        ]);
        if (cancelled) return;
        setStatus(nextStatus);
        setKeys(nextKeys);
        setModels(nextModels);
      } catch (caught) {
        if (!cancelled) setLoadError(toSpiritError(caught));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [engine, reloadToken, refreshToken]);

  const options = providerOptions(models, keys, engineProviders(status));
  const probeReport = localProbe?.state === "ready" ? localProbe.report.probe : null;
  const catalog = buildOpenCodeCatalog({
    target: "local",
    engineProviders: engineProviders(status),
    probe: probeReport,
  });
  // One list: every provider the owner can add a key for, with the catalog's honest
  // model count, auth mode and state. A saved key is local evidence of a connection.
  const merged: ProviderEntry[] = options.map((option) => {
    const known = catalog.find((entry) => entry.id === option.id);
    const base: ProviderEntry = known ?? {
      id: option.id,
      name: option.label,
      modelCount: null,
      freeModelCount: 0,
      authMode: "api_key",
      state: "available",
      evidence: "Not in the engine catalog yet; a key can still be added.",
    };
    const hasKey = keys.some((key) => key.provider === option.id && key.state !== "missing");
    return hasKey && base.state !== "connected"
      ? { ...base, state: "connected", evidence: "A provider key is saved on this Mac." }
      : { ...base, name: option.label };
  });
  for (const entry of catalog) {
    if (!merged.some((item) => item.id === entry.id)) merged.push(entry);
  }
  const shown = filterProviders(sortProviders(merged), query);

  function statusFor(provider: string): KeyStatus | null {
    return (
      keys.find(
        (candidate) => candidate.provider === provider && candidate.state !== "missing",
      ) ?? null
    );
  }

  async function save(provider: string): Promise<void> {
    if (!engine) return;
    const label = providerLabel(provider);
    const secret = draft.trim();
    setDraft("");
    if (!secret) {
      setError(invalidInput("Enter a provider key first."));
      return;
    }
    setBusy(provider);
    setError(null);
    setNotice(null);
    try {
      await engine.storeKey(provider, secret);
      let verified: KeyStatus;
      try {
        verified = await engine.verifyKey(provider);
      } catch {
        verified = { provider, state: "unverified", last_checked_at: null };
      }
      setKeys((current) => upsertKey(current, verified));
      setKeyFor(null);
      setAddOpen(false);
      setQuery("");
      setNotice(
        verified.state === "saved"
          ? `${label} connected and verified inside OpenCode.`
          : verified.state === "invalid"
            ? `${label} rejected this key. It is saved; verify it again or replace it.`
            : `${label} key saved. The engine could not verify it yet; use Verify key to retry.`,
      );
      setReloadToken((token) => token + 1);
    } catch (caught) {
      const mapped = toSpiritError(caught);
      setError({ ...mapped, message: mapped.message.replaceAll(secret, "•••") });
    } finally {
      setBusy(null);
    }
  }

  async function verify(provider: string): Promise<void> {
    if (!engine) return;
    const label = providerLabel(provider);
    setBusy(provider);
    setError(null);
    setNotice(null);
    try {
      const checked = await engine.verifyKey(provider);
      setKeys((current) => upsertKey(current, checked));
      setNotice(
        checked.state === "saved"
          ? `${label} key verified.`
          : checked.state === "invalid"
            ? `${label} rejected this key. Replace or remove it.`
            : `${label} is saved, but the engine could not confirm it yet.`,
      );
      setReloadToken((token) => token + 1);
    } catch (caught) {
      setError(toSpiritError(caught));
    } finally {
      setBusy(null);
    }
  }

  async function remove(provider: string): Promise<void> {
    if (!engine) return;
    setBusy(provider);
    setError(null);
    setNotice(null);
    try {
      const removed = await engine.deleteKey(provider);
      setKeys((current) => upsertKey(current, removed));
      setRemoveId(null);
      setNotice(`${providerLabel(provider)} key removed from OpenCode.`);
      setReloadToken((token) => token + 1);
    } catch (caught) {
      setError(toSpiritError(caught));
    } finally {
      setBusy(null);
    }
  }

  function openKeyDialog(provider: string): void {
    setKeyFor(provider);
    setDraft("");
    setError(null);
    setNotice(null);
  }

  const allConnected = merged.filter((entry) => entry.state === "connected");
  const addable = shown.filter((entry) => entry.state !== "connected");
  const keyEntry = keyFor ? (merged.find((entry) => entry.id === keyFor) ?? null) : null;
  const keySaved = keyFor ? statusFor(keyFor) : null;

  function closeAdd(): void {
    setAddOpen(false);
    setQuery("");
  }

  function closeKey(): void {
    setKeyFor(null);
    setDraft("");
    setError(null);
  }

  function countText(entry: ProviderEntry): string {
    return entry.modelCount === null
      ? "models not counted"
      : `${entry.modelCount} model${entry.modelCount === 1 ? "" : "s"}`;
  }

  function connectedRow(entry: ProviderEntry) {
    const saved = statusFor(entry.id);
    const isBusy = busy === entry.id;
    const removing = removeId === entry.id;
    return (
      <div key={entry.id} data-testid={`opencode-provider-${entry.id}`} data-state={entry.state}>
        <Row
          lines={2}
          title={<strong>{entry.name}</strong>}
          detail={
            <>
              {countText(entry)} · {AUTH_MODE_LABELS[entry.authMode]}
              {saved ? ` · ${providerKeyLabel(saved)}` : ""}
            </>
          }
          meta={
            saved ? (
              <span className="nx-provider-row__actions">
                <button
                  type="button"
                  className="nx-btn nx-btn--quiet nx-btn--sm"
                  onClick={() => void verify(entry.id)}
                  disabled={isBusy}
                  aria-label={`Verify ${entry.name} key`}
                >
                  {isBusy ? "Verifying…" : "Verify key"}
                </button>
                <button
                  type="button"
                  className="nx-btn nx-btn--quiet nx-btn--sm"
                  onClick={() => openKeyDialog(entry.id)}
                  disabled={isBusy}
                  aria-label={`Manage ${entry.name} key`}
                >
                  Manage
                </button>
                {removing ? (
                  <>
                    <button
                      type="button"
                      className="nx-btn nx-btn--quiet nx-btn--sm"
                      onClick={() => void remove(entry.id)}
                      disabled={isBusy}
                    >
                      {isBusy ? "Removing…" : "Confirm remove"}
                    </button>
                    <button
                      type="button"
                      className="nx-btn nx-btn--quiet nx-btn--sm"
                      onClick={() => setRemoveId(null)}
                      disabled={isBusy}
                    >
                      Cancel
                    </button>
                  </>
                ) : (
                  <button
                    type="button"
                    className="nx-btn nx-btn--quiet nx-btn--sm"
                    onClick={() => setRemoveId(entry.id)}
                    disabled={isBusy}
                    aria-label={`Remove ${entry.name} key`}
                  >
                    Remove key
                  </button>
                )}
              </span>
            ) : (
              <span className="nx-chip nx-chip--tiny nx-chip--server">Connected</span>
            )
          }
        />
      </div>
    );
  }

  return (
    <div className="nx-harness__providers" data-testid="harness-opencode-providers">
      <div className="ui-providers__head">
        <h4 className="ui-providers__title">Providers</h4>
        <span className="nx-chip nx-chip--tiny nx-chip--server">Inside OpenCode</span>
        {merged.some((entry) => entry.state === "connected") ? (
          <span className="nx-chip nx-chip--tiny nx-chip--local" data-testid="harness-opencode-connected-count">
            {merged.filter((entry) => entry.state === "connected").length} connected
          </span>
        ) : null}
        <button
          type="button"
          className="ui-providers__add"
          onClick={() => setAddOpen(true)}
          disabled={!engine}
          aria-haspopup="dialog"
          aria-label="Add provider"
          data-testid="harness-opencode-add-provider"
        >
          <span aria-hidden="true">+</span> Add provider
        </button>
      </div>
      <p className="nx-form__hint">
        Keys stay in this Mac&apos;s private provider-key file and are never sent to your server.
      </p>

      {!engine ? (
        <div data-testid="harness-opencode-providers-unavailable">
          <EmptyState
            title="Provider keys need the desktop engine"
            description="Provider keys are managed by the running engine in the desktop app. This bridge has no engine surface, so StackSpirit does not pretend to add or verify a key here."
          />
        </div>
      ) : loading ? (
        <p className="nx-form__hint" role="status">
          Reading OpenCode providers…
        </p>
      ) : loadError ? (
        <div role="alert" data-testid="harness-opencode-providers-error">
          <EmptyState
            title={loadError.message}
            description={loadError.hint ?? undefined}
            action={
              <button
                type="button"
                className="nx-btn nx-btn--quiet nx-btn--sm"
                onClick={() => setReloadToken((token) => token + 1)}
              >
                Try again
              </button>
            }
          />
        </div>
      ) : (
        <>
          {status ? (
            <p className="nx-form__hint" data-testid="harness-opencode-engine-state">
              Engine {status.state.state}
              {status.selected_model ? ` · current model ${status.selected_model.label}` : ""}
            </p>
          ) : null}
          <MenuGroup label={`Connected${allConnected.length ? ` · ${allConnected.length}` : ""}`}>
            {allConnected.length === 0 ? (
              <div className="ui-providers__empty" role="status" data-testid="harness-opencode-no-connected">
                <EmptyState
                  title="No providers connected"
                  description="Use Add provider to connect one with an API key."
                />
              </div>
            ) : (
              allConnected.map(connectedRow)
            )}
          </MenuGroup>
        </>
      )}

      {notice ? (
        <p className="nx-form__hint" role="status" data-testid="harness-opencode-provider-notice">
          {notice}
        </p>
      ) : null}
      {error && !keyFor ? (
        <p className="nx-form__error" role="alert">
          {error.message}
        </p>
      ) : null}

      <Dialog
        open={addOpen}
        onClose={closeAdd}
        title="Add provider"
        description="Pick a provider, then paste its API key."
        data-testid="harness-add-provider-dialog"
        toolbar={
          <input
            id={searchId}
            type="search"
            className="nx-input"
            value={query}
            placeholder="Search providers"
            aria-label="Search providers"
            onChange={(event) => setQuery(event.target.value)}
          />
        }
      >
        <ScrollRegion fade={false} aria-label="Providers you can add">
          {addable.length === 0 ? (
            <div role="status">
              <EmptyState
                title={
                  query.trim() ? "No provider matches that search" : "Every provider is connected"
                }
                description={
                  query.trim()
                    ? "Try a shorter name, or clear the search to see every provider."
                    : undefined
                }
              />
            </div>
          ) : null}
          {PROVIDER_GROUPS.filter((group) => group.state !== "connected").map((group) => {
            const members = addable.filter((entry) => entry.state === group.state);
            if (members.length === 0) return null;
            return (
              <MenuGroup key={group.state} label={group.label}>
                {members.map((entry) => (
                  <div
                    key={entry.id}
                    data-testid={`opencode-provider-${entry.id}`}
                    data-state={entry.state}
                  >
                    <Row
                      lines={2}
                      title={<strong>{entry.name}</strong>}
                      detail={
                        <>
                          {countText(entry)} · {AUTH_MODE_LABELS[entry.authMode]}
                        </>
                      }
                      meta={
                        <button
                          type="button"
                          className="nx-btn nx-btn--sm"
                          onClick={() => openKeyDialog(entry.id)}
                          aria-haspopup="dialog"
                          aria-label={`Add key for ${entry.name}`}
                        >
                          Connect
                        </button>
                      }
                    />
                  </div>
                ))}
              </MenuGroup>
            );
          })}
        </ScrollRegion>
      </Dialog>

      <Dialog
        open={keyFor !== null}
        onClose={closeKey}
        title={`${keySaved ? "Manage" : "Connect"} ${keyEntry?.name ?? ""}`.trim()}
        description={`Stored locally; OpenCode uses it for ${keyEntry?.name ?? "this provider"}.`}
        data-testid="harness-provider-key-dialog"
        footer={
          <>
            <button
              type="button"
              className="nx-btn nx-btn--quiet nx-btn--sm"
              onClick={closeKey}
              disabled={busy === keyFor}
            >
              Cancel
            </button>
            <button
              type="submit"
              form={`${searchId}-key`}
              className="nx-btn nx-btn--sm"
              disabled={busy === keyFor}
            >
              {busy === keyFor ? "Saving…" : "Save key"}
            </button>
          </>
        }
      >
        <form
          id={`${searchId}-key`}
          className="ui-dialog-key"
          onSubmit={(event) => {
            event.preventDefault();
            if (keyFor) void save(keyFor);
          }}
        >
          <label>
            <span>API key for {keyEntry?.name}</span>
            <input
              type="password"
              className="nx-input"
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              aria-label={`API key for ${keyEntry?.name ?? ""}`}
              autoComplete="new-password"
              spellCheck={false}
              placeholder={keySaved ? "Paste a new key to replace the saved one" : "Paste the provider key"}
            />
          </label>
          {error ? (
            <p className="nx-form__error" role="alert">
              {error.message}
            </p>
          ) : null}
        </form>
      </Dialog>
    </div>
  );
}


/**
 * The Universal Harness Registry panel. It lists the built-in presets plus the owner's
 * custom manifests, shows Embedded Chat versus Worker-Only and the API-key versus
 * subscription terms note, probes Local and the Home VPS, and offers the desktop
 * Connect, which runs the harness's own login in the embedded terminal. The command,
 * SSH and loopback-forward work lives in `spirit-core` behind the host bridge; this file
 * only renders the terminal it is handed.
 *
 * In a non-desktop bridge (`http-sse`, or a preview) the list is still readable when a
 * surface is present, but Connect is disabled and labelled desktop-only.
 */
export function HarnessesPanel({
  bridge,
  homeConnected = false,
  homeLabel = "Home VPS",
  onRequestConnectServer,
  onOpenChat,
}: HarnessesPanelProps) {
  const surface = bridge.harnesses;
  const desktop = bridge.kind === "tauri" && !bridge.preview;
  const [list, setList] = useState<HarnessListView | null>(null);
  const [loading, setLoading] = useState(Boolean(surface));
  const [listError, setListError] = useState<SpiritError | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [probes, setProbes] = useState<Record<string, ProbeEntry>>({});
  const [connectBusy, setConnectBusy] = useState<string | null>(null);
  const [connectResult, setConnectResult] = useState<ConnectResult | null>(null);
  const [connectError, setConnectError] = useState<SpiritError | null>(null);
  const [login, setLogin] = useState<LoginSession | null>(null);
  const [catalogToken, setCatalogToken] = useState(0);
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [formError, setFormError] = useState<SpiritError | null>(null);
  const [formNotice, setFormNotice] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleteId, setDeleteId] = useState<string | null>(null);
  const [addOpen, setAddOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [connections, setConnections] = useState<Record<string, HarnessConnectionEntry>>({});
  const [targetChoice, setTargetChoice] = useState<Record<string, TargetChoice>>({});
  const [rescanning, setRescanning] = useState(false);
  const [disconnectBusy, setDisconnectBusy] = useState<string | null>(null);
  const connectQueue = useRef<{ manifest: HarnessManifest; targets: HarnessTarget[] } | null>(
    null,
  );
  const alive = useRef(true);
  const ids = {
    id: useId(),
    name: useId(),
    binary: useId(),
    install: useId(),
    auth: useId(),
    surface: useId(),
    protocol: useId(),
    port: useId(),
    tos: useId(),
    docs: useId(),
    apiKey: useId(),
    subscription: useId(),
    chatArgv: useId(),
  };

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    if (!surface) {
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setListError(null);
    surface
      .list()
      .then((next) => {
        if (cancelled) return;
        setProbes({});
        setList(next);
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (cancelled) return;
        setListError(toSpiritError(caught));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [surface, reloadToken]);

  const applyConnections = useCallback((entries: HarnessConnectionEntry[]) => {
    setConnections(Object.fromEntries(entries.map((entry) => [entry.id, entry])));
  }, []);

  // Persisted connection state renders immediately; probes then refine it.
  const loadCachedHarnesses = bridge.loadCachedHarnesses;
  useEffect(() => {
    if (!loadCachedHarnesses) return;
    let cancelled = false;
    loadCachedHarnesses()
      .then((entries) => {
        if (!cancelled && alive.current) applyConnections(entries);
      })
      .catch(() => {
        /* a missing cache just means nothing is shown as connected yet */
      });
    return () => {
      cancelled = true;
    };
  }, [loadCachedHarnesses, applyConnections]);

  async function rescan() {
    setRescanning(true);
    setConnectError(null);
    try {
      if (bridge.probeHarnesses) {
        const entries = await bridge.probeHarnesses();
        if (alive.current) applyConnections(entries);
      }
      if (alive.current) setReloadToken((token) => token + 1);
    } catch (caught) {
      if (alive.current) setConnectError(toSpiritError(caught));
    } finally {
      if (alive.current) setRescanning(false);
    }
  }

  async function disconnect(manifest: HarnessManifest, scope: TargetChoice) {
    if (!bridge.disconnectHarness) return;
    setDisconnectBusy(manifest.id);
    setConnectError(null);
    try {
      const entries = await bridge.disconnectHarness({ id: manifest.id, target: scope });
      if (alive.current) applyConnections(entries);
    } catch (caught) {
      if (alive.current) setConnectError(toSpiritError(caught));
    } finally {
      if (alive.current) setDisconnectBusy(null);
    }
  }

  const probeOne = useCallback(
    async (id: string, target: HarnessTarget) => {
      if (!surface) return;
      const key = probeKey(id, target);
      setProbes((current) => ({ ...current, [key]: { state: "loading" } }));
      try {
        const report = await withTimeout(
          surface.probe({ id, target }),
          PROBE_TIMEOUT_MS,
        );
        if (!alive.current) return;
        setProbes((current) => ({ ...current, [key]: { state: "ready", report } }));
      } catch (caught) {
        if (!alive.current) return;
        setProbes((current) => ({
          ...current,
          [key]: { state: "error", error: toSpiritError(caught) },
        }));
      }
    },
    [surface],
  );

  useEffect(() => {
    if (!surface || !list) return;
    const harnesses = list.harnesses;
    let cancelled = false;
    async function probeAll() {
      for (const manifest of harnesses) {
        if (cancelled) return;
        await probeOne(manifest.id, "local");
        if (homeConnected) {
          if (cancelled) return;
          await probeOne(manifest.id, "home_vps");
        }
      }
    }
    void probeAll();
    return () => {
      cancelled = true;
    };
  }, [surface, list, homeConnected, probeOne]);

  /** Connect on the chosen scope; "Both" signs in on each missing side in turn. */
  function connectScope(manifest: HarnessManifest, scope: TargetChoice) {
    const entry = connections[manifest.id];
    const connection = entry?.connection ?? "disconnected";
    const missing = scopeTargets(scope, homeConnected).filter(
      (target) => !connectedOn(connection, target === "local" ? "local" : "remote"),
    );
    const [first, ...rest] = missing.length > 0 ? missing : scopeTargets(scope, homeConnected);
    if (!first) return;
    connectQueue.current = rest.length > 0 ? { manifest, targets: rest } : null;
    void connect(manifest, first);
  }

  function continueQueue() {
    const queued = connectQueue.current;
    connectQueue.current = null;
    if (!queued) return;
    const [next, ...rest] = queued.targets;
    if (!next) return;
    connectQueue.current = rest.length > 0 ? { manifest: queued.manifest, targets: rest } : null;
    void connect(queued.manifest, next);
  }

  async function connect(
    manifest: HarnessManifest,
    target: HarnessTarget,
  ) {
    if (!surface) return;
    const key = probeKey(manifest.id, target);
    setConnectBusy(key);
    setConnectError(null);
    setConnectResult(null);
    setLogin(null);
    try {
      const started = await surface.connectStart({ id: manifest.id, target });
      if (!alive.current) return;
      if (started.terminal_id && bridge.terminal) {
        setLogin({ manifest, target, started, finished: false });
      } else {
        if (started.terminal_id) {
          setConnectError({
            code: "internal",
            message: "This build has no embedded terminal to run the sign-in in.",
            hint: null,
            retryable: false,
          });
        }
        setConnectResult({ name: manifest.name, target, started });
        continueQueue();
      }
    } catch (caught) {
      connectQueue.current = null;
      if (!alive.current) return;
      setConnectError(toSpiritError(caught));
    } finally {
      if (alive.current) setConnectBusy(null);
    }
  }

  // The login ended (or the owner closed its terminal): type the result, re-probe, and
  // refresh the catalog. A provider flips to connected only when the probe proves it.
  async function finishLogin(session: LoginSession, code: number | null) {
    if (!alive.current) return;
    setLogin((current) => (current === session ? { ...session, finished: true } : current));
    const key = probeKey(session.manifest.id, session.target);
    try {
      if (surface?.connectFinish) {
        const outcome = await surface.connectFinish({
          id: session.manifest.id,
          target: session.target,
          exit_code: code,
        });
        if (!alive.current) return;
        setProbes((current) => ({
          ...current,
          [key]: { state: "ready", report: outcome.report },
        }));
        if (outcome.error) setConnectError(toSpiritError(outcome.error));
      } else {
        await probeOne(session.manifest.id, session.target);
        if (code !== 0) {
          setConnectError({
            code: "refused",
            message: `${session.manifest.name} sign-in ${
              code === null ? "ended without an exit status" : `exited with status ${code}`
            }`,
            hint: "Press Connect to try again.",
            retryable: false,
          });
        }
      }
    } catch (caught) {
      if (!alive.current) return;
      setConnectError(toSpiritError(caught));
    } finally {
      if (alive.current) {
        setCatalogToken((token) => token + 1);
        if (bridge.loadCachedHarnesses) {
          bridge
            .loadCachedHarnesses()
            .then((entries) => alive.current && applyConnections(entries))
            .catch(() => undefined);
        }
        continueQueue();
      }
    }
  }

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!surface || saving) return;
    const validation = validateForm(form);
    if (validation) {
      setFormError(validation);
      setFormNotice(null);
      return;
    }
    const manifest = buildManifest(form);
    setSaving(true);
    setFormError(null);
    setFormNotice(null);
    try {
      const saved = await surface.saveCustom(manifest);
      if (!alive.current) return;
      setForm(EMPTY_FORM);
      setFormNotice(`${saved.name} saved. Its next probe uses the new manifest.`);
      setReloadToken((token) => token + 1);
    } catch (caught) {
      if (!alive.current) return;
      setFormError(toSpiritError(caught));
    } finally {
      if (alive.current) setSaving(false);
    }
  }

  async function removeCustom(id: string) {
    if (!surface || deleting) return;
    setDeleting(true);
    setFormError(null);
    try {
      await surface.deleteCustom(id);
      if (!alive.current) return;
      setDeleteId(null);
      setFormNotice("Harness removed.");
      setReloadToken((token) => token + 1);
    } catch (caught) {
      if (!alive.current) return;
      setFormError(toSpiritError(caught));
    } finally {
      if (alive.current) setDeleting(false);
    }
  }

  const popularityOrder = (manifest: HarnessManifest): number => {
    const known = HARNESS_POPULARITY.indexOf(manifest.id === "cursor" ? "cursor-cli" : manifest.id);
    if (known >= 0) return known;
    return manifest.builtin ? HARNESS_POPULARITY.length : HARNESS_POPULARITY.length + 1;
  };
  const ordered = [...(list?.harnesses ?? [])]
    .map((manifest, index) => ({ manifest, index }))
    .sort((a, b) => popularityOrder(a.manifest) - popularityOrder(b.manifest) || a.index - b.index)
    .map((item) => item.manifest);

  function renderCard(manifest: HarnessManifest) {
    const local = probes[probeKey(manifest.id, "local")];
    const home = probes[probeKey(manifest.id, "home_vps")];
    const localProbe = local?.state === "ready" ? local.report.probe : null;
    const homeProbe = home?.state === "ready" ? home.report.probe : null;
    const capability = localProbe?.capability ?? (
      manifestSurface(manifest) === "orchestrator_and_workers"
        ? "orchestrator_and_workers"
        : "workers_only"
    );
    const orchestrator = capability === "orchestrator_and_workers";
    const localStatus = localProbe ? cardStatus(localProbe) : null;
    const homeStatus = homeProbe ? cardStatus(homeProbe) : null;
    const bundledReady = Boolean(localProbe?.bundled) && localStatus === "ready";
    const localBusy = connectBusy === probeKey(manifest.id, "local");
    const homeBusy = connectBusy === probeKey(manifest.id, "home_vps");
    const install =
      localStatus === "not_installed" && localProbe
        ? (local?.state === "ready" ? local.report.plan.install_command : null) ??
          manifest.install_cmd
        : null;
    const removing = deleteId === manifest.id;
    const pinned = manifest.id === "opencode" || connections[manifest.id]?.pinned === true;
    const persisted = connections[manifest.id]?.connection;
    const connection: HarnessConnectionEntry["connection"] = pinned
      ? "both"
      : persisted ??
        (localStatus === "ready" && homeStatus === "ready"
          ? "both"
          : localStatus === "ready"
            ? "local"
            : homeStatus === "ready"
              ? "remote"
              : "disconnected");
    const choice: TargetChoice = targetChoice[manifest.id] ?? "both";
    const choiceTargets = scopeTargets(choice, homeConnected);
    const connectedOnChoice = choiceTargets.every((target) =>
      connectedOn(connection, target === "local" ? "local" : "remote"),
    );
    const disconnectBusyHere = disconnectBusy === manifest.id;
    const connectBusyHere = localBusy || homeBusy;
    const canSignInLocal = desktop && surface && localStatus === "installed_needs_signin";
    const canSignInHome =
      desktop && surface && homeConnected && homeStatus === "installed_needs_signin";
    return (
      <li className="nx-card" key={manifest.id} data-testid={`harness-${manifest.id}`}>
        <div className="nx-block__head">
          <div style={{ display: "flex", gap: 10, alignItems: "center" }}>
            <BrandIcon id={manifest.id} name={manifest.name} />
            <div>
              <h3 style={{ margin: 0, fontSize: 14 }}>{manifest.name}</h3>
              <span
                style={{ display: "inline-flex", gap: 4, flexWrap: "wrap" }}
                data-testid={`harness-${manifest.id}-machines`}
                data-connection={connection}
                aria-label={`Connected on ${
                  connection === "both"
                    ? "Both"
                    : connection === "local"
                      ? "This Mac"
                      : connection === "remote"
                        ? "Server"
                        : "no machine"
                }`}
              >
                {connectedOn(connection, "local") ? (
                  <span
                    className="nx-chip nx-chip--tiny nx-chip--local"
                    data-testid={`harness-${manifest.id}-badge-local`}
                  >
                    <MachineIcon kind="local" /> This Mac
                  </span>
                ) : null}
                {connectedOn(connection, "remote") ? (
                  <span
                    className="nx-chip nx-chip--tiny nx-chip--server"
                    data-testid={`harness-${manifest.id}-badge-remote`}
                  >
                    <MachineIcon kind="remote" /> Server
                  </span>
                ) : null}
                {connection === "disconnected" ? (
                  <span
                    className="nx-chip nx-chip--tiny nx-chip--muted"
                    data-testid={`harness-${manifest.id}-badge-none`}
                  >
                    Not connected
                  </span>
                ) : null}
              </span>
              <div className="nx-form__hint" data-testid={`harness-${manifest.id}-local`}>
                <ProbeStatus
                  entry={local}
                  bundled={bundledReady}
                  onRetry={() => void probeOne(manifest.id, "local")}
                />
              </div>
              {homeConnected ? (
                <div className="nx-form__hint" data-testid={`harness-${manifest.id}-home`}>
                  {homeLabel}:{" "}
                  <ProbeStatus
                    entry={home}
                    onRetry={() => void probeOne(manifest.id, "home_vps")}
                  />
                </div>
              ) : null}
            </div>
          </div>
          <span style={{ display: "inline-flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
            <span
              className={`nx-chip nx-chip--tiny ${orchestrator ? "nx-chip--local" : "nx-chip--muted"}`}
              data-testid={`harness-${manifest.id}-surface`}
            >
              {orchestrator ? "Orchestrator + Workers" : "Workers"}
            </span>
            {canSignInLocal ? (
              <button
                type="button"
                className="nx-btn nx-btn--sm"
                disabled={localBusy}
                onClick={() => void connect(manifest, "local")}
              >
                {localBusy ? "Starting…" : "Sign in"}
              </button>
            ) : null}
            {canSignInHome ? (
              <button
                type="button"
                className="nx-btn nx-btn--sm nx-btn--quiet"
                disabled={homeBusy}
                onClick={() => void connect(manifest, "home_vps")}
              >
                {homeBusy ? "Starting…" : `Sign in on ${homeLabel}`}
              </button>
            ) : null}
            {pinned ? (
              <span
                className="nx-chip nx-chip--tiny nx-chip--owner"
                data-testid={`harness-${manifest.id}-pinned`}
              >
                Connected · always on
              </span>
            ) : (
              <span
                style={{ display: "inline-flex", gap: 6, alignItems: "center" }}
                data-testid={`harness-${manifest.id}-actions`}
              >
                <select
                  className="nx-select"
                  aria-label={`${manifest.name} target`}
                  data-testid={`harness-${manifest.id}-target`}
                  value={choice}
                  onChange={(event) =>
                    setTargetChoice((current) => ({
                      ...current,
                      [manifest.id]: event.target.value as TargetChoice,
                    }))
                  }
                >
                  <option value="both">{TARGET_LABELS.both}</option>
                  <option value="local">{TARGET_LABELS.local}</option>
                  {homeConnected ? (
                    <option value="remote">{TARGET_LABELS.remote}</option>
                  ) : null}
                </select>
                {connectedOnChoice ? (
                  <button
                    type="button"
                    className="nx-btn nx-btn--sm nx-btn--quiet"
                    data-testid={`harness-${manifest.id}-disconnect`}
                    disabled={!bridge.disconnectHarness || disconnectBusyHere}
                    onClick={() => void disconnect(manifest, choice)}
                  >
                    {disconnectBusyHere ? "Disconnecting…" : "Disconnect"}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="nx-btn nx-btn--sm"
                    data-testid={`harness-${manifest.id}-connect`}
                    disabled={!desktop || !surface || connectBusyHere}
                    title={!desktop ? "Connecting is available in the desktop app only." : undefined}
                    onClick={() => connectScope(manifest, choice)}
                  >
                    {connectBusyHere ? "Starting…" : "Connect"}
                  </button>
                )}
              </span>
            )}
            {!manifest.builtin ? (
              removing ? (
                <>
                  <button
                    type="button"
                    className="nx-btn nx-btn--sm nx-btn--quiet"
                    disabled={deleting}
                    onClick={() => void removeCustom(manifest.id)}
                  >
                    {deleting ? "Removing…" : "Confirm remove"}
                  </button>
                  <button
                    type="button"
                    className="nx-btn nx-btn--sm nx-btn--quiet"
                    disabled={deleting}
                    onClick={() => setDeleteId(null)}
                  >
                    Cancel
                  </button>
                </>
              ) : (
                <button
                  type="button"
                  className="nx-btn nx-btn--sm nx-btn--quiet"
                  onClick={() => setDeleteId(manifest.id)}
                >
                  Remove
                </button>
              )
            ) : null}
          </span>
        </div>

        {canSignInHome && homeProbe?.oauth_callback_port ? (
          <p className="nx-form__hint" data-testid={`harness-${manifest.id}-forward`}>
            {homeLabel} sign-in uses a temporary loopback forward on 127.0.0.1:
            {homeProbe.oauth_callback_port}.
          </p>
        ) : null}
        {install ? (
          <p className="nx-form__hint" data-testid={`harness-${manifest.id}-install`}>
            Install: <code>{install}</code>
          </p>
        ) : null}

        {manifest.id === "opencode" ? (
          <OpenCodeProviders
            engine={bridge.engine}
            localProbe={local}
            refreshToken={catalogToken}
          />
        ) : null}
      </li>
    );
  }

  return (
    <div
      className="nx-block"
      role="region"
      aria-label="Harness registry"
      data-testid="harnesses-panel"
    >
      <div className="nx-block__head">
        <h2>Harnesses</h2>
        <span style={{ display: "inline-flex", gap: 8, alignItems: "center" }}>
          {!desktop ? (
            <span className="nx-chip nx-chip--tiny nx-chip--muted">Desktop only</span>
          ) : null}
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            disabled={!surface || loading}
            onClick={() => setReloadToken((token) => token + 1)}
          >
            Refresh
          </button>
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            data-testid="harnesses-rescan"
            disabled={!surface || rescanning}
            onClick={() => void rescan()}
          >
            {rescanning ? "Rescanning…" : "Rescan"}
          </button>
        </span>
      </div>

      <p className="nx-banner" data-testid="harnesses-banner">
        {HARNESSES_BANNER}
      </p>

      {!surface ? (
        <p className="nx-banner nx-banner--warn" role="status">
          Harness connect is available in the desktop app. This bridge has no harness
          surface, so StackSpirit does not pretend to probe or connect a harness.
        </p>
      ) : null}

      {listError ? (
        <p className="nx-form__error nx-form__error--block" role="alert">
          {listError.message}
          {listError.hint ? <span className="nx-form__hint"> {listError.hint}</span> : null}
        </p>
      ) : null}

      {list && list.warnings.length > 0 ? (
        <ul className="nx-banner nx-banner--warn" aria-label="Harness registry warnings">
          {list.warnings.map((warning) => (
            <li key={warning}>{warning}</li>
          ))}
        </ul>
      ) : null}

      {login && bridge.terminal ? (
        <section
          aria-label={`${login.manifest.name} sign-in`}
          data-testid="harness-login"
          style={{ display: "grid", gap: 6 }}
        >
          <p className="nx-banner" role="status">
            <strong>{login.manifest.name}</strong> · {targetLabel(login.target, homeLabel)} ·
            running <code>{login.started.command ?? "the sign-in"}</code>.
            {login.finished ? " Finished." : " Finish the sign-in in the terminal."}
          </p>
          <HarnessLoginTerminal
            terminal={bridge.terminal}
            terminalId={login.started.terminal_id ?? ""}
            label={`${login.manifest.name} sign-in terminal`}
            onExit={(code) => void finishLogin(login, code)}
          />
          <div>
            <button
              type="button"
              className="nx-btn nx-btn--quiet nx-btn--sm"
              onClick={() => setLogin(null)}
            >
              {login.finished ? "Close terminal" : "Cancel sign-in"}
            </button>
          </div>
        </section>
      ) : null}

      {connectError ? (
        <p className="nx-form__error nx-form__error--block" role="alert">
          {connectError.message}
          {connectError.hint ? (
            <span className="nx-form__hint"> {connectError.hint}</span>
          ) : null}
        </p>
      ) : null}
      {connectResult ? (
        <div className="nx-banner" role="status" data-testid="harness-connect-result">
          <strong>{connectResult.name}</strong> ·{" "}
          {targetLabel(connectResult.target, homeLabel)}. {connectResult.started.message}
          {connectResult.started.forward_port
            ? ` Temporary loopback forward on 127.0.0.1:${connectResult.started.forward_port}.`
            : ""}
        </div>
      ) : null}

      {loading ? (
        <p className="nx-form__hint" role="status">
          Reading the harness registry…
        </p>
      ) : null}

      {!homeConnected && surface && onRequestConnectServer ? (
        <p className="nx-form__hint">
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            onClick={onRequestConnectServer}
          >
            Connect a Home VPS
          </button>
        </p>
      ) : null}

      {ordered.length > 0 ? (
        <ul
          className="nx-block"
          style={{ listStyle: "none", padding: 0, margin: 0 }}
          aria-label="Harnesses"
          data-testid="harnesses-list"
        >
          {ordered.map(renderCard)}
        </ul>
      ) : null}

      <section className="nx-card" aria-label="Add your own harness" data-testid="harness-add-custom-card">
        <div className="nx-block__head">
          <div>
            <h3 style={{ margin: 0, fontSize: 14 }}>Add your own harness</h3>
            <p className="nx-form__hint">
              Anything not listed? Add it yourself or ask chat to set it up.
            </p>
          </div>
          <span style={{ display: "inline-flex", flexWrap: "wrap", gap: 8 }}>
            <button
              type="button"
              className="nx-btn nx-btn--quiet nx-btn--sm nx-harness__add"
              aria-expanded={addOpen}
              onClick={() => setAddOpen((open) => !open)}
              data-testid="harness-add-custom"
            >
              <span aria-hidden="true">+</span>{" "}
              {addOpen ? "Close" : "Add custom harness"}
            </button>
            {onOpenChat ? (
              <button
                type="button"
                className="nx-btn nx-btn--quiet nx-btn--sm"
                onClick={() => onOpenChat(ADD_HARNESS_PROMPT)}
                data-testid="harness-ask-chat"
              >
                Ask Global Orchestrator / Local Chat to help add
              </button>
            ) : null}
          </span>
        </div>
        {addOpen ? (
          <form className="nx-form" onSubmit={(event) => void submit(event)}>
          <div className="nx-form__grid">
            <label className="nx-field" htmlFor={ids.id}>
              ID
              <input
                id={ids.id}
                value={form.id}
                onChange={(event) => setForm({ ...form, id: event.target.value })}
                placeholder="my-harness"
                spellCheck={false}
                autoComplete="off"
              />
            </label>
            <label className="nx-field" htmlFor={ids.binary}>
              Binary
              <input
                id={ids.binary}
                value={form.binary}
                onChange={(event) => setForm({ ...form, binary: event.target.value })}
                placeholder="my-harness"
                spellCheck={false}
                autoComplete="off"
              />
            </label>
          </div>

          <label className="nx-field" htmlFor={ids.name}>
            Name
            <input
              id={ids.name}
              value={form.name}
              onChange={(event) => setForm({ ...form, name: event.target.value })}
              placeholder="My Harness"
              autoComplete="off"
            />
          </label>

          <div className="nx-form__grid">
            <label className="nx-field" htmlFor={ids.surface}>
              Surface
              <select
                id={ids.surface}
                value={form.surface}
                onChange={(event) => {
                  const nextSurface = event.target.value as HarnessSurface;
                  setForm({
                    ...form,
                    surface: nextSurface,
                    protocol: protocolForSurface(nextSurface),
                  });
                }}
              >
                <option value="orchestrator_and_workers">
                  Orchestrator + Workers (ACP / Embedded Chat)
                </option>
                <option value="workers_only_terminal">
                  Workers Only (Stock CLI Terminal View)
                </option>
              </select>
            </label>
            <label className="nx-field" htmlFor={ids.protocol}>
              Protocol
              <select
                id={ids.protocol}
                value={form.protocol}
                onChange={(event) => {
                  const nextProtocol = event.target.value as HarnessProtocol;
                  setForm({
                    ...form,
                    protocol: nextProtocol,
                    surface: surfaceForProtocol(nextProtocol),
                  });
                }}
              >
                {(Object.keys(PROTOCOL_LABELS) as HarnessProtocol[]).map((protocol) => (
                  <option value={protocol} key={protocol}>
                    {PROTOCOL_LABELS[protocol]}
                  </option>
                ))}
              </select>
            </label>
          </div>

          {showsChatArgv(form) ? (
            <>
            <label className="nx-field" htmlFor={ids.chatArgv}>
              Chat launch arguments (one per line)
              <textarea
                id={ids.chatArgv}
                value={form.chatArgv}
                onChange={(event) => setForm({ ...form, chatArgv: event.target.value })}
                rows={3}
                placeholder="acp"
                spellCheck={false}
                autoComplete="off"
              />
            </label>
              <p className="nx-form__hint" data-testid="harness-chat-argv-hint">
                The harness&apos;s own ACP start arguments after its binary (for example{" "}
                <code>goose</code> + <code>acp</code>). StackSpirit never runs it through a
                shell and never puts a credential in it. Leave empty and the harness is
                recorded but not launchable for chat yet; this only records the command and
                does not install anything.
              </p>
            </>
          ) : null}

          <label className="nx-field" htmlFor={ids.port}>
            OAuth callback port
            <input
              id={ids.port}
              type="number"
              min={1}
              max={65_535}
              value={form.oauthPort}
              onChange={(event) => setForm({ ...form, oauthPort: event.target.value })}
              placeholder="optional"
              autoComplete="off"
            />
          </label>

          <label className="nx-field" htmlFor={ids.install}>
            Install command (shown, never run automatically)
            <input
              id={ids.install}
              value={form.installCommand}
              onChange={(event) =>
                setForm({ ...form, installCommand: event.target.value })
              }
              placeholder="npm install -g my-harness"
              spellCheck={false}
              autoComplete="off"
            />
          </label>

          <label className="nx-field" htmlFor={ids.auth}>
            Sign-in command (shell-free)
            <input
              id={ids.auth}
              value={form.authCommand}
              onChange={(event) => setForm({ ...form, authCommand: event.target.value })}
              placeholder="my-harness login"
              spellCheck={false}
              autoComplete="off"
            />
          </label>

          <div className="nx-form__check">
            <input
              id={ids.apiKey}
              type="checkbox"
              checked={form.apiKey}
              onChange={(event) => setForm({ ...form, apiKey: event.target.checked })}
            />
            <label htmlFor={ids.apiKey}>API key (BYOK)</label>
          </div>
          <div className="nx-form__check">
            <input
              id={ids.subscription}
              type="checkbox"
              checked={form.subscription}
              onChange={(event) =>
                setForm({ ...form, subscription: event.target.checked })
              }
            />
            <label htmlFor={ids.subscription}>Subscription sign-in</label>
          </div>

          <label className="nx-field" htmlFor={ids.tos}>
            API-key versus subscription terms note
            <textarea
              id={ids.tos}
              value={form.tosNote}
              onChange={(event) => setForm({ ...form, tosNote: event.target.value })}
              rows={3}
              placeholder="API-key use follows the provider's API terms. Subscription sign-in follows its consumer terms and may be restricted."
            />
          </label>

          <label className="nx-field" htmlFor={ids.docs}>
            Documentation URL
            <input
              id={ids.docs}
              value={form.docsUrl}
              onChange={(event) => setForm({ ...form, docsUrl: event.target.value })}
              placeholder="https://example.com/docs"
              spellCheck={false}
              autoComplete="off"
            />
          </label>

          {formError ? (
            <p className="nx-form__error nx-form__error--block" role="alert">
              {formError.message}
              {formError.hint ? (
                <span className="nx-form__hint"> {formError.hint}</span>
              ) : null}
            </p>
          ) : null}
          {formNotice ? (
            <p className="nx-form__hint" role="status">
              {formNotice}
            </p>
          ) : null}

          <div className="nx-settings__actions">
            <button
              type="submit"
              className="nx-btn"
              disabled={!desktop || !surface || saving}
              title={!desktop ? "Adding a harness is available in the desktop app only." : undefined}
            >
              {saving ? "Saving…" : "Add harness"}
            </button>
            <button
              type="button"
              className="nx-btn nx-btn--quiet"
              onClick={() => setAddOpen(false)}
              disabled={saving}
            >
              Cancel
            </button>
          </div>
        </form>
        ) : null}
      </section>
    </div>
  );
}
