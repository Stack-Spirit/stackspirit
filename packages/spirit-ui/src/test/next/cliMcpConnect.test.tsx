import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import {
  BUILTIN_TOOLS,
  CliMcpConnectPanel,
  REMOTE_MCP_URL,
  clientConfig,
  filterTools,
  validateDraft,
  type McpClientId,
} from "../../next/CliMcpConnectPanel";
import type { ToolsSurface } from "../../bridge/SpiritBridge";

describe("catalog helpers", () => {
  it("ships the required presets", () => {
    expect(BUILTIN_TOOLS).toHaveLength(19);
    expect(BUILTIN_TOOLS.find((t) => t.id === "github")).toMatchObject({
      cli: "gh",
      mcp: "http",
    });
  });

  it("searches by words and filters by category", () => {
    expect(filterTools(BUILTIN_TOOLS, "gh", null).map((t) => t.id)).toContain(
      "github",
    );
    expect(
      filterTools(BUILTIN_TOOLS, "", "databases").map((t) => t.id),
    ).toEqual(["supabase", "postgres"]);
    expect(filterTools(BUILTIN_TOOLS, "zzzz", null)).toEqual([]);
    expect(filterTools(BUILTIN_TOOLS, "deploy", "code_issues")).toEqual([]);
  });

  it("builds local and remote configs for every client without a token", () => {
    const clients: McpClientId[] = [
      "claude-desktop",
      "claude-code",
      "antigravity",
      "cursor",
      "opencode",
    ];
    for (const client of clients) {
      expect(clientConfig(client, "local")).toContain("stackspirit");
      expect(clientConfig(client, "local")).not.toContain("https://");
      expect(clientConfig(client, "remote")).toContain(REMOTE_MCP_URL);
      expect(clientConfig(client, "remote").toLowerCase()).not.toMatch(
        /token|bearer/,
      );
    }
    expect(clientConfig("claude-code", "local")).toBe(
      "claude mcp add stackspirit -- stackspirit mcp",
    );
  });

  it("rejects secrets and bad input in a custom draft", () => {
    const base = {
      kind: "mcp" as const,
      name: "X",
      command: "",
      transport: "http" as const,
      url: "",
    };
    expect(
      validateDraft({ ...base, url: "https://u:p@x.example.com" }),
    ).toMatch(/secret|URL/i);
    expect(
      validateDraft({ ...base, url: "https://x.example.com/mcp?token=abc" }),
    ).toMatch(/secret/i);
    expect(
      validateDraft({ ...base, url: "https://x.example.com/mcp" }),
    ).toBeNull();
    expect(validateDraft({ ...base, kind: "cli", command: "/bin/x" })).toMatch(
      /bare/,
    );
    expect(validateDraft({ ...base, name: " " })).toMatch(/name/);
  });
});

function surface(overrides: Partial<ToolsSurface> = {}): ToolsSurface {
  return {
    list: async () => ({ tools: [], warnings: ["Preview."], home_connected: false }),
    probe: vi.fn(),
    connect: vi.fn(),
    saveCustom: vi.fn(),
    deleteCustom: vi.fn(),
    installStackspiritMcp: vi.fn(),
    ...overrides,
  } as ToolsSurface;
}

describe("CliMcpConnectPanel", () => {
  it("copies the local and remote config per client in MCP mode", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const user = userEvent.setup();
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    render(<CliMcpConnectPanel mode="mcp" homeConnected />);
    await user.click(
      screen.getByRole("button", { name: "Copy config for Cursor" }),
    );
    expect(writeText).toHaveBeenLastCalledWith(clientConfig("cursor", "local"));
    await user.click(screen.getByTestId("mcp-mode-remote"));
    await user.click(
      screen.getByRole("button", { name: "Copy config for OpenCode" }),
    );
    expect(writeText).toHaveBeenLastCalledWith(
      clientConfig("opencode", "remote"),
    );
  });

  it("CLI mode has no StackSpirit MCP card and lists only CLI tools", () => {
    render(<CliMcpConnectPanel mode="cli" homeConnected />);
    expect(screen.queryByTestId("mcp-mode-local")).toBeNull();
    expect(screen.getByTestId("tool-docker")).toBeInTheDocument();
    expect(screen.queryByTestId("tool-slack")).toBeNull();
  });

  it("disables Install and Connect without a tools surface", () => {
    render(<CliMcpConnectPanel mode="mcp" homeConnected />);
    expect(
      screen.getByRole("button", { name: "Install into Claude Code" }),
    ).toBeDisabled();
    expect(screen.getByRole("button", { name: "Connect GitHub" })).toBeDisabled();
  });

  it("maps client ids to the bridge wire ids", async () => {
    const installStackspiritMcp = vi.fn().mockResolvedValue({
      client: "claude_code",
      mode: "local",
      installed: false,
      message: "Entry already present; left untouched.",
    });
    const user = userEvent.setup();
    render(
      <CliMcpConnectPanel
        mode="mcp"
        homeConnected
        tools={surface({ installStackspiritMcp })}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: "Install into Claude Code" }),
    );
    expect(installStackspiritMcp).toHaveBeenCalledWith({
      client: "claude_code",
      mode: "local",
    });
    expect(await screen.findByText(/left untouched/)).toBeInTheDocument();
  });

  it("searches and filters the list per mode", async () => {
    const user = userEvent.setup();
    render(<CliMcpConnectPanel mode="mcp" homeConnected />);
    await user.type(
      screen.getByRole("searchbox", { name: "Search tools" }),
      "postgres",
    );
    expect(screen.getByTestId("tool-postgres")).toBeInTheDocument();
    expect(screen.queryByTestId("tool-github")).toBeNull();
    await user.clear(screen.getByRole("searchbox", { name: "Search tools" }));
    await user.click(screen.getByTestId("category-communication_calendar"));
    expect(screen.getByTestId("tool-slack")).toBeInTheDocument();
    expect(screen.queryByTestId("tool-docker")).toBeNull();
  });

  it("falls back to Local when no Home is connected and marks typed failures", async () => {
    const connect = vi.fn().mockRejectedValue({
      code: "preview_unavailable",
      message: "Not in preview.",
      hint: null,
      retryable: false,
    });
    const user = userEvent.setup();
    render(
      <CliMcpConnectPanel
        mode="cli"
        homeConnected={false}
        tools={surface({ connect })}
      />,
    );
    expect(
      screen.getByRole("combobox", { name: "Target for GitHub" }),
    ).toHaveValue("local");
    await user.click(screen.getByRole("button", { name: "Connect GitHub" }));
    expect(connect).toHaveBeenCalledWith({ id: "github", target: "local" });
    expect(await screen.findByTestId("connect-error-github")).toHaveTextContent(
      "preview_unavailable",
    );
    expect(screen.getByTestId("dot-mac-github")).toHaveAccessibleName(
      "Mac not connected",
    );
  });

  it("refuses a secret in a custom MCP draft and saves a clean one through the bridge", async () => {
    const saveCustom = vi.fn().mockResolvedValue({});
    const user = userEvent.setup();
    render(
      <CliMcpConnectPanel
        mode="mcp"
        homeConnected
        tools={surface({ saveCustom })}
      />,
    );
    await user.click(screen.getByRole("button", { name: "+ Add custom MCP" }));
    const form = screen.getByTestId("custom-tool-form");
    await user.selectOptions(
      within(form).getByLabelText("MCP transport"),
      "http",
    );
    await user.type(within(form).getByLabelText("Custom tool name"), "Mine");
    await user.type(
      within(form).getByLabelText("URL"),
      "https://x.example.com/mcp?token=abc",
    );
    await user.click(within(form).getByRole("button", { name: "Save tool" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/secret/i);
    expect(saveCustom).not.toHaveBeenCalled();
    await user.clear(within(form).getByLabelText("URL"));
    await user.type(
      within(form).getByLabelText("URL"),
      "https://x.example.com/mcp",
    );
    await user.click(within(form).getByRole("button", { name: "Save tool" }));
    await waitFor(() => expect(saveCustom).toHaveBeenCalledTimes(1));
    expect(saveCustom.mock.calls[0]![0]).toMatchObject({
      id: "mine",
      category: "custom",
      builtin: false,
      cli: null,
      mcp: { transport: "http", url: "https://x.example.com/mcp" },
    });
  });
});
