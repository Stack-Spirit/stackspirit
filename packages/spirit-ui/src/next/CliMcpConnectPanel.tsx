import { useEffect, useMemo, useRef, useState } from "react";

import { toSpiritError, type SpiritError } from "../bridge/errors";
import type {
  StackspiritMcpClient,
  ToolsEntry,
  ToolsSurface,
  ToolsView,
} from "../bridge/SpiritBridge";

export type ToolCategoryId =
  | "deploy_cloud"
  | "code_issues"
  | "communication_calendar"
  | "databases"
  | "browser_docs"
  | "custom";

export type ToolTargetChoice = "both" | "local" | "home";
export type ToolSideState =
  "not_connected" | "connecting" | "connected" | "needs_attention";
export type McpClientId =
  | "claude-desktop"
  | "claude-code"
  | "antigravity"
  | "codex"
  | "cursor"
  | "opencode";
export type McpMode = "local" | "remote";

export interface ToolCatalogEntry {
  id: string;
  name: string;
  category: ToolCategoryId;
  description: string;
  cli?: string;
  mcp?: "stdio" | "http" | "sse";
  custom?: boolean;
}

export interface ToolSideStatus {
  mac: ToolSideState;
  home: ToolSideState;
}

export interface CustomToolDraft {
  kind: "cli" | "mcp";
  name: string;
  /** CLI binary name, or MCP stdio command. */
  command: string;
  /** MCP transport. */
  transport: "stdio" | "http" | "sse";
  /** MCP HTTP/SSE URL. Never holds a secret. */
  url: string;
}

export const CATEGORIES: ReadonlyArray<{ id: ToolCategoryId; label: string }> =
  [
    { id: "deploy_cloud", label: "Deploy & Cloud" },
    { id: "code_issues", label: "Code & Issues" },
    { id: "communication_calendar", label: "Communication & Calendar" },
    { id: "databases", label: "Databases" },
    { id: "browser_docs", label: "Browser & Docs" },
    { id: "custom", label: "Custom" },
  ];

/** Mirrors the spirit-core built-in presets; no secret or account value. */
export const BUILTIN_TOOLS: ReadonlyArray<ToolCatalogEntry> = [
  {
    id: "github",
    name: "GitHub",
    category: "code_issues",
    description: "Repositories, pull requests and issues.",
    cli: "gh",
    mcp: "http",
  },
  {
    id: "vercel",
    name: "Vercel",
    category: "deploy_cloud",
    description: "Deploy and inspect Vercel projects.",
    cli: "vercel",
    mcp: "http",
  },
  {
    id: "cloudflare",
    name: "Cloudflare",
    category: "deploy_cloud",
    description: "Workers, Pages, DNS and R2 through wrangler.",
    cli: "wrangler",
    mcp: "http",
  },
  {
    id: "stripe",
    name: "Stripe",
    category: "deploy_cloud",
    description: "Payments, customers and webhooks.",
    cli: "stripe",
    mcp: "http",
  },
  {
    id: "supabase",
    name: "Supabase",
    category: "databases",
    description: "Postgres, auth and storage projects.",
    cli: "supabase",
    mcp: "http",
  },
  {
    id: "linear",
    name: "Linear",
    category: "code_issues",
    description: "Issues, projects and cycles.",
    mcp: "http",
  },
  {
    id: "slack",
    name: "Slack",
    category: "communication_calendar",
    description: "Read and post in Slack channels.",
    mcp: "http",
  },
  {
    id: "gmail",
    name: "Gmail",
    category: "communication_calendar",
    description: "Search and draft email.",
    mcp: "http",
  },
  {
    id: "google-calendar",
    name: "Google Calendar",
    category: "communication_calendar",
    description: "Read and create calendar events.",
    mcp: "http",
  },
  {
    id: "notion",
    name: "Notion",
    category: "browser_docs",
    description: "Search and edit Notion pages.",
    mcp: "http",
  },
  {
    id: "sentry",
    name: "Sentry",
    category: "code_issues",
    description: "Errors, releases and performance traces.",
    mcp: "http",
  },
  {
    id: "postgres",
    name: "Postgres",
    category: "databases",
    description: "Query a Postgres database.",
    mcp: "stdio",
  },
  {
    id: "playwright",
    name: "Playwright",
    category: "browser_docs",
    description: "Drive a real browser for testing and scraping.",
    mcp: "stdio",
  },
  {
    id: "context7",
    name: "Context7",
    category: "browser_docs",
    description: "Up-to-date library documentation.",
    mcp: "stdio",
  },
  {
    id: "docker",
    name: "Docker",
    category: "deploy_cloud",
    description: "Build and run containers.",
    cli: "docker",
  },
  {
    id: "aws",
    name: "AWS",
    category: "deploy_cloud",
    description: "Amazon Web Services through the aws CLI.",
    cli: "aws",
  },
  {
    id: "gcloud",
    name: "Google Cloud",
    category: "deploy_cloud",
    description: "Google Cloud through the gcloud CLI.",
    cli: "gcloud",
  },
  {
    id: "flyio",
    name: "Fly.io",
    category: "deploy_cloud",
    description: "Deploy apps with flyctl.",
    cli: "flyctl",
  },
  {
    id: "hetzner",
    name: "Hetzner",
    category: "deploy_cloud",
    description: "Hetzner Cloud servers through hcloud.",
    cli: "hcloud",
  },
];

export const REMOTE_MCP_URL = "https://mcp.stackspirit.io/mcp";

export const MCP_CLIENTS: ReadonlyArray<{ id: McpClientId; label: string }> = [
  { id: "claude-desktop", label: "Claude Desktop" },
  { id: "claude-code", label: "Claude Code" },
  { id: "antigravity", label: "Antigravity Desktop" },
  { id: "codex", label: "Codex" },
  { id: "cursor", label: "Cursor" },
  { id: "opencode", label: "OpenCode" },
];

/**
 * The config a client needs to reach StackSpirit. Local is the account-free stdio
 * `stackspirit mcp`; Remote is the account OAuth endpoint. Neither contains a token:
 * the remote client runs its own OAuth sign-in.
 */
export function clientConfig(client: McpClientId, mode: McpMode): string {
  const local = mode === "local";
  switch (client) {
    case "codex":
      return local
        ? "codex mcp add stackspirit -- stackspirit mcp"
        : `codex mcp add stackspirit --url ${REMOTE_MCP_URL}`;
    case "claude-code":
      return local
        ? "claude mcp add stackspirit -- stackspirit mcp"
        : `claude mcp add --transport http stackspirit ${REMOTE_MCP_URL}`;
    case "opencode":
      return JSON.stringify(
        {
          mcp: {
            stackspirit: local
              ? { type: "local", command: ["stackspirit", "mcp"] }
              : { type: "remote", url: REMOTE_MCP_URL },
          },
        },
        null,
        2,
      );
    case "antigravity":
      return JSON.stringify(
        {
          mcpServers: {
            stackspirit: local
              ? { command: "stackspirit", args: ["mcp"] }
              : { serverUrl: REMOTE_MCP_URL },
          },
        },
        null,
        2,
      );
    default:
      return JSON.stringify(
        {
          mcpServers: {
            stackspirit: local
              ? { command: "stackspirit", args: ["mcp"] }
              : client === "cursor"
                ? { url: REMOTE_MCP_URL }
                : {
                    command: "npx",
                    args: ["-y", "mcp-remote", REMOTE_MCP_URL],
                  },
          },
        },
        null,
        2,
      );
  }
}

/** Case-insensitive, all-words search plus an optional category filter. */
export function filterTools(
  tools: ReadonlyArray<ToolCatalogEntry>,
  query: string,
  category: ToolCategoryId | null,
): ToolCatalogEntry[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return tools.filter((tool) => {
    if (category && tool.category !== category) return false;
    const hay =
      `${tool.id} ${tool.name} ${tool.description} ${tool.cli ?? ""}`.toLowerCase();
    return words.every((word) => hay.includes(word));
  });
}

const SECRET_RE =
  /(token=|key=|secret|password|bearer |authorization|apikey|sk-|\/\/[^/\s]*@)/i;

/** Returns an error message, or null when the draft is acceptable. */
export function validateDraft(draft: CustomToolDraft): string | null {
  if (!draft.name.trim()) return "Give the tool a name.";
  if (draft.kind === "cli") {
    if (!draft.command.trim() || /[\s/]/.test(draft.command.trim())) {
      return "Enter a bare executable name, such as mytool.";
    }
  } else if (draft.transport === "stdio") {
    if (!draft.command.trim())
      return "Enter the command that starts the MCP server.";
  } else if (!/^https?:\/\/[^\s@/]+(\/\S*)?$/.test(draft.url.trim())) {
    return "Enter an http(s) URL with no embedded credentials.";
  }
  if (SECRET_RE.test(`${draft.command} ${draft.url}`)) {
    return "Do not paste a secret here. Keep it in the secret vault.";
  }
  return null;
}

export type CliMcpPanelMode = "cli" | "mcp";

export interface CliMcpConnectPanelProps {
  /** Which rail entry this panel renders: CLI Tools or MCP. */
  mode: CliMcpPanelMode;
  homeConnected: boolean;
  homeLabel?: string;
  /**
   * The real `SpiritBridge.tools` surface. Absent on the read-only Web bridge, where
   * the catalog is shown but every action stays visibly unavailable.
   */
  tools?: ToolsSurface;
}

/** Codex has no one-click installer on the wire yet, so it is copy-only. */
export const CLIENT_WIRE: Partial<Record<McpClientId, StackspiritMcpClient>> = {
  "claude-desktop": "claude_desktop",
  "claude-code": "claude_code",
  antigravity: "antigravity",
  cursor: "cursor",
  opencode: "opencode",
};

function entryFromView(view: ToolsView): ToolCatalogEntry {
  return {
    id: view.id,
    name: view.name,
    category: view.category,
    description: view.description,
    cli: view.cli?.binary,
    mcp: view.mcp?.transport,
    custom: !view.builtin,
  };
}

function sideState(state: ToolsView["status"]["mac"]): ToolSideState {
  return state;
}

const DOT_LABEL: Record<ToolSideState, string> = {
  not_connected: "not connected",
  connecting: "connecting",
  connected: "connected",
  needs_attention: "needs attention",
};

const EMPTY_DRAFT: CustomToolDraft = {
  kind: "cli",
  name: "",
  command: "",
  transport: "stdio",
  url: "",
};

const COPY: Record<CliMcpPanelMode, { title: string; lead: string; list: string }> = {
  cli: {
    title: "CLI Tools",
    lead: "Install and sign in to command-line tools on this Mac, your Home, or both.",
    list: "CLI tools",
  },
  mcp: {
    title: "MCP",
    lead: "Connect MCP servers on this Mac, your Home, or both, and add StackSpirit's own MCP to your apps.",
    list: "MCP servers",
  },
};

/**
 * Settings -> CLI Tools / MCP: a searchable catalog with target selection, live Mac and
 * Home status and Connect, all through `SpiritBridge.tools`. Nothing is marked connected
 * unless the bridge reports it; an unavailable action shows the bridge's typed error.
 */
export function CliMcpConnectPanel({
  mode,
  homeConnected,
  homeLabel = "Always-On Home",
  tools,
}: CliMcpConnectPanelProps) {
  const copy_ = COPY[mode];
  const [mcpMode, setMcpMode] = useState<McpMode>("local");
  const [copied, setCopied] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<ToolCategoryId | null>(null);
  const [targets, setTargets] = useState<Record<string, ToolTargetChoice>>({});
  const [statuses, setStatuses] = useState<Record<string, ToolSideStatus>>({});
  const [errors, setErrors] = useState<Record<string, SpiritError>>({});
  const [notes, setNotes] = useState<Record<string, string[]>>({});
  const [views, setViews] = useState<ToolsView[] | null>(null);
  const [warnings, setWarnings] = useState<string[]>([]);
  const [listError, setListError] = useState<SpiritError | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [draft, setDraft] = useState<CustomToolDraft>({ ...EMPTY_DRAFT, kind: mode });
  const [formError, setFormError] = useState<string | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  function reload() {
    if (!tools) return;
    tools
      .list()
      .then((view) => {
        if (!alive.current) return;
        setViews(view.tools);
        setWarnings(view.warnings);
        setListError(null);
      })
      .catch((caught) => {
        if (alive.current) setListError(toSpiritError(caught));
      });
  }

  useEffect(reload, [tools]);

  const live = views !== null && views.length > 0;
  const all = useMemo(
    () => (live ? views.map(entryFromView) : [...BUILTIN_TOOLS]),
    [live, views],
  );
  const inMode = useMemo(
    () => all.filter((tool) => (mode === "cli" ? tool.cli : tool.mcp)),
    [all, mode],
  );
  const visible = useMemo(
    () => filterTools(inMode, query, category),
    [inMode, query, category],
  );

  async function copy(text: string, label: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(label);
      setMessage(null);
    } catch {
      setMessage("This window cannot copy to the clipboard.");
    }
  }

  async function install(client: McpClientId, label: string) {
    const wire = CLIENT_WIRE[client];
    if (!tools || !wire) return;
    try {
      const result = await tools.installStackspiritMcp({
        client: wire,
        mode: mcpMode,
      });
      setMessage(result.message || `Checked StackSpirit MCP for ${label}.`);
    } catch (caught) {
      const error = toSpiritError(caught);
      setMessage(`Could not install into ${label}: ${error.message} (${error.code})`);
    }
  }

  function viewOf(id: string): ToolsView | undefined {
    return views?.find((view) => view.id === id);
  }

  function statusOf(id: string): ToolSideStatus {
    const local = statuses[id];
    if (local) return local;
    const view = viewOf(id);
    return view
      ? { mac: sideState(view.status.mac), home: sideState(view.status.home) }
      : { mac: "not_connected", home: "not_connected" };
  }

  function targetOf(id: string): ToolTargetChoice {
    const chosen = targets[id] ?? viewOf(id)?.target ?? "both";
    return !homeConnected && chosen !== "local" ? "local" : chosen;
  }

  async function connect(tool: ToolCatalogEntry) {
    if (!tools) return;
    const target = targetOf(tool.id);
    const prior = statusOf(tool.id);
    setErrors((e) => Object.fromEntries(Object.entries(e).filter(([id]) => id !== tool.id)));
    setStatuses((s) => ({
      ...s,
      [tool.id]: {
        mac: target !== "home" ? "connecting" : prior.mac,
        home: target !== "local" ? "connecting" : prior.home,
      },
    }));
    try {
      const result = await tools.connect({ id: tool.id, target });
      if (!alive.current) return;
      setStatuses((s) => ({
        ...s,
        [tool.id]: { mac: result.status.mac, home: result.status.home },
      }));
      setNotes((n) => ({ ...n, [tool.id]: result.messages }));
    } catch (caught) {
      if (!alive.current) return;
      setStatuses((s) => ({ ...s, [tool.id]: prior }));
      setErrors((e) => ({ ...e, [tool.id]: toSpiritError(caught) }));
    }
  }

  async function saveCustom() {
    const problem = validateDraft({ ...draft, kind: mode });
    if (problem) return setFormError(problem);
    if (!tools) return setFormError("Saving custom tools needs the desktop app.");
    const isCli = mode === "cli";
    const id = draft.name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "");
    const entry: ToolsEntry = {
      id,
      name: draft.name.trim(),
      category: "custom",
      description: "Custom tool.",
      cli: isCli
        ? { binary: draft.command.trim(), install_cmd: "", auth_cmd: "" }
        : null,
      mcp: isCli
        ? null
        : {
            transport: draft.transport,
            command: draft.transport === "stdio" ? draft.command.trim() : "",
            args: [],
            url: draft.transport === "stdio" ? "" : draft.url.trim(),
          },
      builtin: false,
    };
    try {
      await tools.saveCustom(entry);
      setDraft({ ...EMPTY_DRAFT, kind: mode });
      setFormOpen(false);
      setFormError(null);
      reload();
    } catch (caught) {
      const error = toSpiritError(caught);
      setFormError(`${error.message} (${error.code})`);
    }
  }

  return (
    <div
      className="nx-settings-section"
      data-testid={`settings-${mode}-panel`}
    >
      <header className="nx-settings-section__head">
        <h3>{copy_.title}</h3>
        <p>{copy_.lead}</p>
      </header>

      {mode === "mcp" ? (
        <section className="nx-settings__card" aria-labelledby="ext-apps-heading">
          <h4 id="ext-apps-heading">
            Control StackSpirit from external apps (StackSpirit MCP)
          </h4>
          <div
            className="nx-cli-targets"
            role="group"
            aria-label="StackSpirit MCP mode"
          >
            <button
              type="button"
              className="nx-cli-target"
              aria-pressed={mcpMode === "local"}
              onClick={() => setMcpMode("local")}
              data-testid="mcp-mode-local"
            >
              Local (stdio)
              <small>
                <code>stackspirit mcp</code>, no account needed
              </small>
            </button>
            <button
              type="button"
              className="nx-cli-target"
              aria-pressed={mcpMode === "remote"}
              onClick={() => setMcpMode("remote")}
              data-testid="mcp-mode-remote"
            >
              Account OAuth
              <small>
                <code>{REMOTE_MCP_URL}</code>
              </small>
            </button>
          </div>
          <ul className="nx-cli-tools" aria-label="External apps">
            {MCP_CLIENTS.map((client) => (
              <li
                key={client.id}
                className="nx-cli-tool"
                data-testid={`mcp-client-${client.id}`}
              >
                <strong>{client.label}</strong>
                <button
                  type="button"
                  className="nx-btn nx-btn--sm"
                  disabled={!tools || !CLIENT_WIRE[client.id]}
                  title={
                    tools && CLIENT_WIRE[client.id]
                      ? undefined
                      : "One-click install needs the desktop app. Copy the config instead."
                  }
                  aria-label={`Install into ${client.label}`}
                  onClick={() => void install(client.id, client.label)}
                >
                  Install
                </button>
                <button
                  type="button"
                  className="nx-btn nx-btn--quiet nx-btn--sm"
                  aria-label={`Copy config for ${client.label}`}
                  onClick={() =>
                    void copy(clientConfig(client.id, mcpMode), client.label)
                  }
                >
                  {copied === client.label ? "Copied" : "Copy config"}
                </button>
              </li>
            ))}
          </ul>
          <p className="nx-form__hint">
            No token is in these configs. Account OAuth clients sign in with their
            own OAuth flow.
          </p>
        </section>
      ) : null}

      <section
        className="nx-settings__card"
        aria-labelledby={`tools-hub-heading-${mode}`}
      >
        <h4 id={`tools-hub-heading-${mode}`}>{copy_.list}</h4>
        <input
          type="search"
          className="nx-input"
          placeholder="Search tools"
          aria-label="Search tools"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <div role="group" aria-label="Categories" className="nx-cli-targets">
          <button
            type="button"
            className="nx-chip"
            aria-pressed={category === null}
            onClick={() => setCategory(null)}
          >
            All
          </button>
          {CATEGORIES.map((item) => (
            <button
              key={item.id}
              type="button"
              className="nx-chip"
              aria-pressed={category === item.id}
              onClick={() => setCategory(category === item.id ? null : item.id)}
              data-testid={`category-${item.id}`}
            >
              {item.label}
            </button>
          ))}
        </div>

        {!tools ? (
          <p className="nx-form__hint" role="status" data-testid="tools-unavailable">
            This app does not expose tool status or Connect, so nothing here can be
            marked connected.
          </p>
        ) : null}
        {listError ? (
          <p className="nx-form__error" role="alert" data-testid="tools-list-error">
            Could not read tool status: {listError.message} ({listError.code})
          </p>
        ) : null}
        {tools && !live && !listError && views !== null ? (
          <p className="nx-form__hint" role="status" data-testid="tools-not-live">
            {warnings[0] ?? "Live tool status is unavailable."} Status stays unknown.
          </p>
        ) : null}

        <ul
          className="nx-cli-tools"
          aria-label="Tools"
          style={{ maxHeight: 420, overflowY: "auto" }}
        >
          {visible.map((tool) => {
            const status = statusOf(tool.id);
            const target = targetOf(tool.id);
            const error = errors[tool.id];
            const note = notes[tool.id];
            return (
              <li
                key={tool.id}
                className="nx-cli-tool"
                data-testid={`tool-${tool.id}`}
              >
                <div className="nx-cli-tool__name">
                  <strong>{tool.name}</strong>
                  <span className="nx-provider__meta">
                    {mode === "cli"
                      ? `CLI ${tool.cli}`
                      : `MCP ${tool.mcp}`}{" "}
                    · {tool.description}
                  </span>
                  {error ? (
                    <span
                      className="nx-form__error"
                      role="alert"
                      data-testid={`connect-error-${tool.id}`}
                    >
                      Connect failed: {error.message} ({error.code})
                    </span>
                  ) : null}
                  {note && note.length > 0 ? (
                    <span
                      className="nx-form__hint"
                      role="status"
                      data-testid={`connect-note-${tool.id}`}
                    >
                      {note.join(" ")}
                    </span>
                  ) : null}
                </div>
                <select
                  aria-label={`Target for ${tool.name}`}
                  value={target}
                  onChange={(event) =>
                    setTargets((t) => ({
                      ...t,
                      [tool.id]: event.target.value as ToolTargetChoice,
                    }))
                  }
                >
                  <option value="both" disabled={!homeConnected}>
                    Both (Recommended)
                  </option>
                  <option value="local">Local Mac</option>
                  <option value="home" disabled={!homeConnected}>
                    {homeLabel}
                  </option>
                </select>
                <span
                  className={`nx-dot nx-dot--${status.mac}`}
                  role="img"
                  aria-label={`Mac ${DOT_LABEL[status.mac]}`}
                  data-testid={`dot-mac-${tool.id}`}
                />
                <span
                  className={`nx-dot nx-dot--${status.home}`}
                  role="img"
                  aria-label={`Home ${DOT_LABEL[status.home]}`}
                  data-testid={`dot-home-${tool.id}`}
                />
                <button
                  type="button"
                  className="nx-btn nx-btn--sm"
                  disabled={
                    !tools ||
                    status.mac === "connecting" ||
                    status.home === "connecting"
                  }
                  title={tools ? undefined : "Connect needs the desktop app."}
                  aria-label={`Connect ${tool.name}`}
                  onClick={() => void connect(tool)}
                >
                  Connect
                </button>
              </li>
            );
          })}
        </ul>
        {visible.length === 0 ? (
          <p className="nx-form__hint" role="status">
            No tools match.
          </p>
        ) : null}
        {!homeConnected ? (
          <p className="nx-form__hint" data-testid="home-unavailable">
            No Always-On Home is connected, so tools connect on this Mac only.
          </p>
        ) : null}

        <button
          type="button"
          className="nx-btn nx-btn--quiet"
          onClick={() => setFormOpen((open) => !open)}
          aria-expanded={formOpen}
        >
          {mode === "cli" ? "+ Add custom CLI" : "+ Add custom MCP"}
        </button>
        {formOpen ? (
          <form
            data-testid="custom-tool-form"
            onSubmit={(event) => {
              event.preventDefault();
              void saveCustom();
            }}
          >
            <input
              aria-label="Custom tool name"
              placeholder="Name"
              value={draft.name}
              onChange={(e) => setDraft({ ...draft, name: e.target.value })}
            />
            {mode === "mcp" ? (
              <select
                aria-label="MCP transport"
                value={draft.transport}
                onChange={(e) =>
                  setDraft({
                    ...draft,
                    transport: e.target.value as CustomToolDraft["transport"],
                  })
                }
              >
                <option value="stdio">stdio</option>
                <option value="http">HTTP</option>
                <option value="sse">SSE</option>
              </select>
            ) : null}
            {mode === "cli" || draft.transport === "stdio" ? (
              <input
                aria-label="Command"
                placeholder={
                  mode === "cli" ? "Binary, e.g. mytool" : "Command, e.g. npx"
                }
                value={draft.command}
                onChange={(e) =>
                  setDraft({ ...draft, command: e.target.value })
                }
              />
            ) : (
              <input
                aria-label="URL"
                placeholder="https://…"
                value={draft.url}
                onChange={(e) => setDraft({ ...draft, url: e.target.value })}
              />
            )}
            <button type="submit" className="nx-btn nx-btn--sm">
              Save tool
            </button>
            <p className="nx-form__hint">
              Never paste a key or token. Secrets live in the secret vault.
            </p>
            {formError ? (
              <p className="nx-form__error" role="alert">
                {formError}
              </p>
            ) : null}
          </form>
        ) : null}
      </section>

      {message ? (
        <p className="nx-form__hint" role="status">
          {message}
        </p>
      ) : null}
    </div>
  );
}
