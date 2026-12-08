export function duration(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs)) return "–";
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${m % 60}m`;
  return `${Math.floor(h / 24)}d ${h % 24}h`;
}

export function gib(value: number | null | undefined, digits = 1): string {
  return value === null || value === undefined ? "–" : `${value.toFixed(digits)} GiB`;
}

export function ageSince(iso: string | undefined | null, nowMs: number): string {
  if (!iso) return "–";
  const t = Date.parse(iso);
  return Number.isFinite(t) ? duration((nowMs - t) / 1000) : "–";
}

const KIND_LABELS: Record<string, string> = {
  desktop: "StackSpirit Desktop",
  desktop_ui: "StackSpirit Desktop",
  antigravity: "Antigravity",
  claude_desktop: "Claude Desktop",
  claude_code: "Claude Code",
  cursor: "Cursor",
  opencode: "OpenCode",
  opencode_desktop: "OpenCode Desktop",
  opencode_cli: "OpenCode CLI",
  opencode_web: "OpenCode Web",
  chat: "StackSpirit Chat",
  mcp: "MCP client",
  mirror: "Mirror",
  api: "API",
  agent: "Agent",
};

export function kindLabel(kind: string | undefined | null): string {
  if (!kind) return "Unknown";
  return KIND_LABELS[kind] ?? kind.replace(/_/g, " ");
}

/** Compact token count: 950, 12.4k, 1.2M. */
export function tokens(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return "–";
  if (value < 1000) return String(Math.round(value));
  if (value < 1_000_000) return `${(value / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  return `${(value / 1_000_000).toFixed(2).replace(/0$/, "").replace(/\.0$/, "")}M`;
}

/** USD with cents; sub-cent spend keeps four decimals so tiny runs are not shown as $0.00. */
export function usd(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) return "–";
  return value > 0 && value < 0.01 ? `$${value.toFixed(4)}` : `$${value.toFixed(2)}`;
}
