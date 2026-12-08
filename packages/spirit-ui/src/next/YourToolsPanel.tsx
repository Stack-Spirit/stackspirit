import { useCallback, useEffect, useRef, useState } from "react";

import { toSpiritError, type SpiritError } from "../bridge/errors";
import type { SpiritBridge } from "../bridge/SpiritBridge";
import type {
  CliScanEntry,
  HarnessConnection,
  HarnessConnectionEntry,
  HarnessTarget,
  McpInventory,
  UnifiedCliReport,
} from "../bridge/wire";
import { BrandIcon, hasBrandIcon } from "./HarnessIcons";

export interface YourToolsPanelProps {
  bridge: SpiritBridge;
  homeConnected: boolean;
  homeLabel: string;
  /** Opens Local Chat or the Global Orchestrator with this prompt pre-filled. */
  onOpenChat?: (prompt: string) => void;
}

/** CLIs worth listing before the first scan: harness CLIs first, then developer CLIs. */
export const KNOWN_CLIS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "claude-code", label: "Claude Code" },
  { id: "codex", label: "Codex" },
  { id: "cursor-cli", label: "Cursor" },
  { id: "antigravity", label: "Antigravity" },
  { id: "opencode", label: "OpenCode" },
  { id: "gemini-cli", label: "Gemini CLI" },
  { id: "gh", label: "GitHub CLI" },
  { id: "docker", label: "Docker" },
  { id: "supabase", label: "Supabase" },
  { id: "stripe", label: "Stripe" },
  { id: "vercel", label: "Vercel" },
  { id: "aws", label: "AWS" },
  { id: "gcloud", label: "gcloud" },
  { id: "fly", label: "Fly.io" },
  { id: "kubectl", label: "kubectl" },
  { id: "terraform", label: "Terraform" },
  { id: "pnpm", label: "pnpm" },
  { id: "uv", label: "uv" },
  { id: "cargo", label: "Cargo" },
  { id: "node", label: "Node" },
];

const CLI_LABELS: Record<string, string> = {
  stackspirit: "StackSpirit",
  cursor: "Cursor",
  ...Object.fromEntries(KNOWN_CLIS.map((cli) => [cli.id, cli.label])),
};

export type CliPill =
  "signed_in" | "installed" | "not_installed" | "not_scanned";

const PILL_LABEL: Record<CliPill, string> = {
  signed_in: "Signed in",
  installed: "Installed",
  not_installed: "Not installed",
  not_scanned: "Not scanned",
};

export function cliPill(entry: CliScanEntry | undefined): CliPill {
  if (!entry) return "not_scanned";
  if (!entry.installed || entry.auth === "not_installed")
    return "not_installed";
  return entry.auth === "signed_in" ? "signed_in" : "installed";
}

function targetName(target: HarnessTarget, homeLabel: string): string {
  return target === "local" ? "This Mac" : homeLabel;
}

/** Merge per-machine scans (bridges without the unified API) into one report. */
function mergeScans(
  reports: Array<{
    target: HarnessTarget;
    clis: CliScanEntry[];
    timed_out: boolean;
  }>,
): UnifiedCliReport {
  const byId = new Map<
    string,
    { id: string; local: CliScanEntry | null; remote: CliScanEntry | null }
  >();
  for (const report of reports) {
    for (const entry of report.clis) {
      const row = byId.get(entry.id) ?? {
        id: entry.id,
        local: null,
        remote: null,
      };
      if (report.target === "local") row.local = entry;
      else row.remote = entry;
      byId.set(entry.id, row);
    }
  }
  return {
    clis: [...byId.values()],
    timed_out: reports.some((r) => r.timed_out),
  };
}

/** Prompts carry names only; never a token, path or command output. */
export function cliSetupPrompt(
  label: string,
  pill: CliPill,
  where: string,
): string {
  return pill === "installed"
    ? `Sign in to the ${label} CLI on ${where}. Walk me through the login and verify it afterwards. Do not print any token.`
    : `Install the ${label} CLI on ${where}, then sign in and verify it works. Do not print any token.`;
}

export function mcpSetupPrompt(name: string, where: string): string {
  return `Help me add the ${name} MCP server to my harnesses on ${where}. Ask me for anything you need. Keep secrets in the StackSpirit secret vault and never print them.`;
}

function Pill({
  pill,
  side,
  text,
}: {
  pill: CliPill;
  side: "Mac" | "Server";
  text?: string;
}) {
  const tone =
    pill === "signed_in" ? "ok" : pill === "installed" ? "warn" : "muted";
  return (
    <span
      className={`nx-tool-pill nx-tool-pill--${tone}`}
      data-pill={pill}
      data-side={side}
    >
      {side}: {text ?? PILL_LABEL[pill]}
    </span>
  );
}

function AddRow({
  kind,
  where,
  onOpenChat,
  build,
  onAdded,
}: {
  kind: "CLI" | "MCP";
  where: string;
  onOpenChat?: (prompt: string) => void;
  build: (name: string, where: string) => string;
  /** Called after the chat hand-off so the list can rescan. */
  onAdded?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const clean = name.trim().replace(/[^\w .@/+-]/g, "");
  return (
    <div className="nx-tools__add">
      <button
        type="button"
        className="nx-btn nx-btn--quiet nx-btn--sm"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        data-testid={`add-${kind.toLowerCase()}`}
      >
        Add {kind}
      </button>
      {open ? (
        <form
          className="nx-tools__add-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (clean && onOpenChat) {
              onOpenChat(build(clean, where));
              onAdded?.();
            }
          }}
        >
          <input
            className="nx-input"
            aria-label={`${kind} name`}
            placeholder={kind === "CLI" ? "e.g. heroku" : "e.g. Linear"}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
          <button
            type="submit"
            className="nx-btn nx-btn--sm"
            disabled={!clean || !onOpenChat}
            data-testid={`add-${kind.toLowerCase()}-chat`}
          >
            Set up in Chat
          </button>
        </form>
      ) : null}
    </div>
  );
}

export interface YourClisPanelProps {
  bridge: SpiritBridge;
  homeConnected: boolean;
  homeLabel: string;
  onOpenChat?: (prompt: string) => void;
}

/**
 * Settings → Your CLIs. One unified list (harness CLIs and developer CLIs) with a
 * `Mac` and a `Server` status pill per row. Saved state loads from the cache on open;
 * Rescan refreshes it. Names, versions and status only.
 */
export function YourClisPanel({
  bridge,
  homeConnected,
  homeLabel,
  onOpenChat,
}: YourClisPanelProps) {
  // Presence flags only: binding here would create a new function each render.
  const canScan = Boolean(bridge.rescanClis || bridge.scanClis);
  const canLoad = Boolean(bridge.loadCachedClis);

  const [report, setReport] = useState<UnifiedCliReport | null>(null);
  const [scanning, setScanning] = useState(false);
  const [scanError, setScanError] = useState<SpiritError | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    if (!bridge.loadCachedClis) return;
    let cancelled = false;
    bridge
      .loadCachedClis()
      .then((cached) => {
        if (!cancelled && cached) setReport((current) => current ?? cached);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [bridge]);

  const runScan = useCallback(async () => {
    if (!bridge.rescanClis && !bridge.scanClis) return;
    setScanning(true);
    setScanError(null);
    try {
      let next: UnifiedCliReport;
      if (bridge.rescanClis) {
        next = await bridge.rescanClis();
      } else {
        const targets: HarnessTarget[] = homeConnected
          ? ["local", "home_vps"]
          : ["local"];
        next = mergeScans(
          await Promise.all(targets.map((t) => bridge.scanClis!(t))),
        );
      }
      if (alive.current) setReport(next);
    } catch (caught) {
      if (alive.current) setScanError(toSpiritError(caught));
    } finally {
      if (alive.current) setScanning(false);
    }
  }, [bridge, homeConnected]);

  const byId = new Map((report?.clis ?? []).map((c) => [c.id, c]));
  const ids = [
    ...KNOWN_CLIS.map((c) => c.id),
    ...(report?.clis ?? [])
      .map((c) => c.id)
      .filter((id) => !KNOWN_CLIS.some((k) => k.id === id)),
  ];

  return (
    <div className="nx-settings-section" data-testid="settings-clis-panel">
      <header className="nx-settings-section__head">
        <h3>Your CLIs</h3>
        <p>
          Command-line tools on This Mac and your Server, harness CLIs and
          developer CLIs in one list.
        </p>
      </header>

      <section
        className="nx-settings__card"
        aria-labelledby="tools-clis-heading"
        data-testid="tools-clis"
      >
        <div className="nx-tools__head">
          <div>
            <h4 id="tools-clis-heading">Installed CLIs</h4>
            <p className="nx-tools__sub">
              {report
                ? "Saved scan shown; Rescan to refresh."
                : "Not scanned yet."}
            </p>
          </div>
          <button
            type="button"
            className="nx-btn"
            disabled={!canScan || scanning}
            title={canScan ? undefined : "Scanning needs the desktop app."}
            onClick={() => void runScan()}
            data-testid="scan-clis"
          >
            {scanning ? "Scanning…" : "Rescan"}
          </button>
        </div>
        {!canScan && !canLoad ? (
          <p className="nx-form__hint" role="status">
            This app cannot scan CLIs, so nothing here is marked installed.
          </p>
        ) : null}
        {scanError ? (
          <p className="nx-form__error" role="alert" data-testid="scan-error">
            Could not scan: {scanError.message} ({scanError.code})
          </p>
        ) : null}
        {!homeConnected ? (
          <p className="nx-form__hint" data-testid="tools-home-unavailable">
            No Server is connected, so only This Mac is scanned.
          </p>
        ) : null}
        {report?.timed_out ? (
          <p className="nx-form__hint">
            The scan timed out; some CLIs may be missing.
          </p>
        ) : null}

        <ul className="nx-tools__list" aria-label="CLIs">
          {ids.map((id) => {
            const entry = byId.get(id);
            const label = CLI_LABELS[id] ?? id;
            const mac = cliPill(
              report ? (entry?.local ?? undefined) : undefined,
            );
            const serverNotConnected = !homeConnected && !entry?.remote;
            const server = cliPill(
              report ? (entry?.remote ?? undefined) : undefined,
            );
            const fixSides: Array<{ where: string; pill: CliPill }> = [];
            if (mac === "installed" || mac === "not_installed")
              fixSides.push({ where: "This Mac", pill: mac });
            if (
              !serverNotConnected &&
              (server === "installed" || server === "not_installed")
            )
              fixSides.push({ where: homeLabel, pill: server });
            const fix = fixSides[0];
            const where = fixSides.map((s) => s.where).join(" and ");
            return (
              <li key={id} className="nx-tools__row" data-testid={`cli-${id}`}>
                <BrandIcon id={id} name={label} size={24} />
                <span className="nx-tools__name">
                  <strong>{label}</strong>
                  {entry?.local?.version ? (
                    <small>Mac v{entry.local.version}</small>
                  ) : null}
                  {entry?.remote?.version ? (
                    <small>Server v{entry.remote.version}</small>
                  ) : null}
                </span>
                <span data-testid={`cli-local-${id}`}>
                  <Pill pill={mac} side="Mac" />
                </span>
                <span data-testid={`cli-remote-${id}`}>
                  <Pill
                    pill={server}
                    side="Server"
                    text={serverNotConnected ? "Not connected" : undefined}
                  />
                </span>
                {fix ? (
                  <button
                    type="button"
                    className="nx-btn nx-btn--quiet nx-btn--sm"
                    disabled={!onOpenChat}
                    onClick={() =>
                      onOpenChat?.(cliSetupPrompt(label, fix.pill, where))
                    }
                    aria-label={`Set up ${label} on ${where} in Chat`}
                    data-testid={`cli-fix-${id}`}
                  >
                    Set up / Fix in Chat
                  </button>
                ) : null}
              </li>
            );
          })}
        </ul>
        <AddRow
          kind="CLI"
          where={homeConnected ? `This Mac and ${homeLabel}` : "This Mac"}
          onOpenChat={onOpenChat}
          build={(name, w) => cliSetupPrompt(name, "not_installed", w)}
          onAdded={() => void runScan()}
        />
      </section>
    </div>
  );
}

export interface YourMcpsPanelProps {
  bridge: SpiritBridge;
  homeConnected: boolean;
  homeLabel: string;
  onOpenChat?: (prompt: string) => void;
}

function mcpIconId(name: string): string {
  const key = `mcp-${name.toLowerCase()}`;
  return hasBrandIcon(key) ? key : hasBrandIcon("mcp") ? "mcp" : name;
}

function mcpSummary(server: McpInventory["servers"][number]): string {
  const run =
    server.transport === "stdio"
      ? [server.command, ...server.args].filter(Boolean).join(" ")
      : (server.url ?? "");
  return [
    server.transport,
    run,
    server.env_keys.length ? `env ${server.env_keys.join(", ")}` : "",
    server.header_keys.length ? `headers ${server.header_keys.join(", ")}` : "",
  ]
    .filter(Boolean)
    .join(" · ");
}

const ALWAYS_HARNESSES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "opencode", label: "OpenCode" },
  { id: "stackspirit", label: "StackSpirit" },
];

type MachineBadge = "Mac" | "Server" | "Both";

function machineBadge(connection: HarnessConnection): MachineBadge {
  return connection === "both"
    ? "Both"
    : connection === "remote"
      ? "Server"
      : "Mac";
}

function onTarget(connection: HarnessConnection, target: HarnessTarget) {
  if (connection === "both") return true;
  return target === "local" ? connection === "local" : connection === "remote";
}

interface ConnectedHarness {
  id: string;
  label: string;
  badge: MachineBadge;
  configPresent: boolean;
}

/**
 * Settings → Your MCPs. Only harnesses connected to StackSpirit are listed (OpenCode and
 * StackSpirit always), each as an accordion that reveals the MCP servers attached to it.
 */
export function YourMcpsPanel({
  bridge,
  homeConnected,
  homeLabel,
  onOpenChat,
}: YourMcpsPanelProps) {
  const list = Boolean(bridge.listHarnessMcps);
  const toggle = Boolean(bridge.toggleHarnessMcp);

  const [mcpTarget, setMcpTarget] = useState<HarnessTarget>("local");
  const activeMcpTarget: HarnessTarget = homeConnected ? mcpTarget : "local";
  const [inventory, setInventory] = useState<McpInventory | null>(null);
  const [connections, setConnections] = useState<
    HarnessConnectionEntry[] | null
  >(null);
  const [mcpError, setMcpError] = useState<SpiritError | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [openIds, setOpenIds] = useState<ReadonlySet<string>>(new Set());
  const [pick, setPick] = useState<Record<string, string>>({});
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    if (!bridge.loadCachedHarnesses) return;
    let cancelled = false;
    bridge
      .loadCachedHarnesses()
      .then((entries) => {
        if (!cancelled) setConnections(entries);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [bridge]);

  useEffect(() => {
    if (!bridge.listHarnessMcps) return;
    let cancelled = false;
    bridge
      .listHarnessMcps(activeMcpTarget)
      .then((inv) => {
        if (cancelled) return;
        setInventory(inv);
        setMcpError(null);
      })
      .catch((caught: unknown) => {
        if (!cancelled) setMcpError(toSpiritError(caught));
      });
    return () => {
      cancelled = true;
    };
  }, [bridge, activeMcpTarget]);

  async function onToggle(server: string, harness: string, enabled: boolean) {
    if (!bridge.toggleHarnessMcp) return;
    const key = `${server}:${harness}`;
    setBusyKey(key);
    try {
      const next = await bridge.toggleHarnessMcp({
        target: activeMcpTarget,
        harness_id: harness,
        server_name: server,
        enabled,
      });
      if (!alive.current) return;
      setInventory(next);
      setMcpError(null);
    } catch (caught) {
      if (alive.current) setMcpError(toSpiritError(caught));
    } finally {
      if (alive.current) setBusyKey(null);
    }
  }

  const mcpWhere = targetName(activeMcpTarget, homeLabel);

  // Connected harnesses on the chosen machine. Without the persisted connection
  // surface, a harness counts as connected when its config exists on this machine.
  const connected: ConnectedHarness[] = [];
  const seen = new Set<string>();
  const labels = new Map(
    (inventory?.harnesses ?? []).map((h) => [h.harness_id, h]),
  );
  const fallbackBadge: MachineBadge =
    activeMcpTarget === "local" ? "Mac" : "Server";
  for (const always of ALWAYS_HARNESSES) {
    const entry = connections?.find((e) => e.id === always.id);
    seen.add(always.id);
    connected.push({
      id: always.id,
      label: labels.get(always.id)?.label ?? always.label,
      badge: entry ? machineBadge(entry.connection) : fallbackBadge,
      configPresent: labels.get(always.id)?.config_present ?? false,
    });
  }
  if (connections) {
    for (const e of connections) {
      if (seen.has(e.id) || e.connection === "disconnected") continue;
      if (!onTarget(e.connection, activeMcpTarget)) continue;
      seen.add(e.id);
      connected.push({
        id: e.id,
        label: labels.get(e.id)?.label ?? CLI_LABELS[e.id] ?? e.id,
        badge: machineBadge(e.connection),
        configPresent: labels.get(e.id)?.config_present ?? false,
      });
    }
  } else {
    for (const h of inventory?.harnesses ?? []) {
      if (seen.has(h.harness_id) || !h.config_present) continue;
      seen.add(h.harness_id);
      connected.push({
        id: h.harness_id,
        label: h.label,
        badge: fallbackBadge,
        configPresent: true,
      });
    }
  }

  function flip(id: string) {
    setOpenIds((current) => {
      const next = new Set(current);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  }

  return (
    <div className="nx-settings-section" data-testid="settings-mcps-panel">
      <header className="nx-settings-section__head">
        <h3>Your MCPs</h3>
        <p>
          Connected harnesses on {mcpWhere}. Open one to see the MCP servers
          attached to it.
        </p>
      </header>

      <section
        className="nx-settings__card"
        aria-labelledby="tools-mcps-heading"
        data-testid="tools-mcps"
      >
        <div className="nx-tools__head">
          <div>
            <h4 id="tools-mcps-heading">MCP servers by harness</h4>
            <p className="nx-tools__sub">
              Only harnesses connected to StackSpirit are shown.
            </p>
          </div>
          <div className="nx-segment" role="group" aria-label="MCP machine">
            <button
              type="button"
              aria-pressed={activeMcpTarget === "local"}
              onClick={() => setMcpTarget("local")}
            >
              This Mac
            </button>
            <button
              type="button"
              aria-pressed={activeMcpTarget === "home_vps"}
              disabled={!homeConnected}
              onClick={() => setMcpTarget("home_vps")}
            >
              {homeLabel}
            </button>
          </div>
        </div>
        {!list ? (
          <p className="nx-form__hint" role="status">
            This app cannot read harness MCP configs.
          </p>
        ) : null}
        {mcpError ? (
          <p className="nx-form__error" role="alert" data-testid="mcp-error">
            {mcpError.message} ({mcpError.code})
          </p>
        ) : null}
        {inventory?.warnings.map((w) => (
          <p key={w} className="nx-form__hint">
            {w}
          </p>
        ))}
        <ul
          className="nx-tools__list"
          aria-label={`Connected harnesses on ${mcpWhere}`}
        >
          {connected.map((h) => {
            const attached = (inventory?.servers ?? []).filter((s) =>
              s.enabled_harnesses.includes(h.id),
            );
            const available = (inventory?.servers ?? []).filter(
              (s) => !s.enabled_harnesses.includes(h.id),
            );
            const open = openIds.has(h.id);
            const panelId = `mcp-harness-panel-${h.id}`;
            const chosen = pick[h.id] ?? available[0]?.name ?? "";
            return (
              <li
                key={h.id}
                className="nx-tools__mcp"
                data-testid={`mcp-harness-${h.id}`}
              >
                <button
                  type="button"
                  className="nx-tools__row nx-tools__acc-head"
                  aria-expanded={open}
                  aria-controls={panelId}
                  onClick={() => flip(h.id)}
                  data-testid={`mcp-harness-toggle-${h.id}`}
                >
                  <BrandIcon id={h.id} name={h.label} size={24} />
                  <span className="nx-tools__name">
                    <strong>{h.label}</strong>
                    <small>
                      {attached.length}{" "}
                      {attached.length === 1 ? "MCP" : "MCPs"} attached
                    </small>
                  </span>
                  <span
                    className="nx-tool-pill nx-tool-pill--muted"
                    data-testid={`mcp-harness-badge-${h.id}`}
                  >
                    {h.badge}
                  </span>
                  <span className="nx-tools__chev" aria-hidden="true">
                    {open ? "▾" : "▸"}
                  </span>
                </button>
                {open ? (
                  <div
                    id={panelId}
                    className="nx-tools__acc-body"
                    role="region"
                    aria-label={`MCP servers on ${h.label}`}
                  >
                    {attached.length === 0 ? (
                      <p className="nx-form__hint" role="status">
                        No MCP servers attached to {h.label} yet.
                      </p>
                    ) : (
                      <ul className="nx-tools__list" aria-label={`${h.label} MCPs`}>
                        {attached.map((server) => {
                          const key = `${server.name}:${h.id}`;
                          return (
                            <li
                              key={server.name}
                              className="nx-tools__row"
                              data-testid={`mcp-${h.id}-${server.name}`}
                            >
                              <BrandIcon
                                id={mcpIconId(server.name)}
                                name={server.name}
                                size={20}
                              />
                              <span className="nx-tools__name">
                                <strong>{server.name}</strong>
                                <small>{mcpSummary(server)}</small>
                              </span>
                              <label className="nx-tools__toggle is-on">
                                <input
                                  type="checkbox"
                                  checked
                                  disabled={
                                    !toggle ||
                                    !h.configPresent ||
                                    busyKey === key
                                  }
                                  aria-label={`${server.name} on ${h.label}`}
                                  onChange={() =>
                                    void onToggle(server.name, h.id, false)
                                  }
                                />
                                <span className="nx-tools__state">Attached</span>
                              </label>
                              <button
                                type="button"
                                className="nx-btn nx-btn--quiet nx-btn--sm"
                                disabled={
                                  !toggle ||
                                  !h.configPresent ||
                                  busyKey === key
                                }
                                onClick={() =>
                                  void onToggle(server.name, h.id, false)
                                }
                                aria-label={`Detach ${server.name} from ${h.label}`}
                              >
                                Detach
                              </button>
                            </li>
                          );
                        })}
                      </ul>
                    )}
                    <div className="nx-tools__foot">
                      {available.length > 0 ? (
                        <>
                          <select
                            className="nx-input"
                            aria-label={`MCP to attach to ${h.label}`}
                            value={chosen}
                            onChange={(event) =>
                              setPick((p) => ({
                                ...p,
                                [h.id]: event.target.value,
                              }))
                            }
                          >
                            {available.map((s) => (
                              <option key={s.name} value={s.name}>
                                {s.name}
                              </option>
                            ))}
                          </select>
                          <button
                            type="button"
                            className="nx-btn nx-btn--sm"
                            disabled={!toggle || !h.configPresent || !chosen}
                            onClick={() => void onToggle(chosen, h.id, true)}
                            data-testid={`mcp-attach-${h.id}`}
                          >
                            Attach
                          </button>
                        </>
                      ) : null}
                      <button
                        type="button"
                        className="nx-btn nx-btn--quiet nx-btn--sm"
                        disabled={!onOpenChat}
                        onClick={() =>
                          onOpenChat?.(
                            `Add an MCP server to ${h.label} on ${mcpWhere}. Ask me which one and for anything you need. Keep secrets in the StackSpirit secret vault and never print them.`,
                          )
                        }
                        data-testid={`mcp-ask-chat-${h.id}`}
                      >
                        Ask chat to add one
                      </button>
                    </div>
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
        <div className="nx-tools__foot">
          <AddRow
            kind="MCP"
            where={mcpWhere}
            onOpenChat={onOpenChat}
            build={mcpSetupPrompt}
          />
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            disabled={!onOpenChat}
            onClick={() =>
              onOpenChat?.(
                `Review the MCP servers attached to each harness on ${mcpWhere} and suggest what to add or clean up.`,
              )
            }
            data-testid="mcp-setup-chat"
          >
            Set up in Chat
          </button>
        </div>
      </section>
    </div>
  );
}
