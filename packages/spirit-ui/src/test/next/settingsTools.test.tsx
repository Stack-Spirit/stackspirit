import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import type {
  CliAuthStatus,
  CliScanEntry,
  ConnectionSnapshot,
  HarnessConnectionEntry,
  HostProfile,
  UnifiedCliReport,
} from "../../bridge/wire";
import { SettingsView } from "../../next/SettingsView";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const AT = "2026-11-27T10:00:00.000Z";
const bridges: SpiritBridge[] = [];

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetFleetStore();
});

function snapshot(connected: boolean): ConnectionSnapshot {
  return {
    state: connected ? "connected" : "disconnected",
    host_id: connected ? "h1" : null,
    since: connected ? AT : null,
    latency: null,
    last_ok_at: connected ? AT : null,
    error: null,
  };
}

function host(): HostProfile {
  return {
    id: "h1",
    label: "Studio VPS",
    ssh: { user: "owner", host: "203.0.113.90", port: 22 },
    identity_file: null,
    stackspirit_home: null,
    default_project: null,
    host_key: { algorithm: "ssh-ed25519", sha256: "SHA256:x", pinned_at: AT },
    created_at: AT,
    updated_at: AT,
    last_connected_at: AT,
  };
}

function entry(id: string, auth: CliAuthStatus): CliScanEntry {
  return {
    id,
    installed: auth !== "not_installed",
    version: auth === "not_installed" ? null : "1.0.0",
    auth,
  };
}

function setup(connected: boolean, overrides: Partial<SpiritBridge> = {}) {
  const mock = new MockBridge("busy");
  bridges.push(mock);
  const bridge = {
    ...mock,
    scanClis: mock.scanClis,
    listHarnessMcps: mock.listHarnessMcps,
    toggleHarnessMcp: mock.toggleHarnessMcp,
    kind: "tauri" as const,
    preview: false,
    ...overrides,
  } as unknown as SpiritBridge;
  resetFleetStore();
  useFleetStore.setState({
    bridge,
    preview: false,
    status: "ready",
    connection: snapshot(connected),
    hosts: [host()],
    hostsLoaded: true,
    selectedHostId: "h1",
  });
  return bridge;
}

describe("Settings: Your CLIs", () => {
  it("splits Your CLIs, Your MCPs and Connect into separate sections", async () => {
    const user = userEvent.setup();
    setup(true);
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
      />,
    );
    expect(screen.getByTestId("tools-clis")).toBeInTheDocument();
    expect(screen.queryByTestId("tools-mcps")).toBeNull();
    await user.click(screen.getByRole("tab", { name: "Your MCPs" }));
    expect(screen.getByTestId("tools-mcps")).toBeInTheDocument();
    expect(screen.queryByTestId("tools-clis")).toBeNull();
    await user.click(
      screen.getByRole("tab", { name: "Connect to StackSpirit" }),
    );
    expect(screen.getByTestId("settings-connect-panel")).toBeInTheDocument();
  });

  it("shows one unified list with icons and loads the cached scan on open", async () => {
    const cached: UnifiedCliReport = {
      timed_out: false,
      clis: [
        {
          id: "claude-code",
          local: entry("claude-code", "signed_in"),
          remote: entry("claude-code", "not_installed"),
        },
        {
          id: "codex",
          local: entry("codex", "not_signed_in"),
          remote: entry("codex", "signed_in"),
        },
      ],
    };
    const loadCachedClis = vi.fn(async () => cached);
    setup(true, { loadCachedClis });
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
      />,
    );
    expect(screen.getByTestId("cli-local-gh")).toHaveTextContent(
      "Mac: Not scanned",
    );
    await waitFor(() =>
      expect(screen.getByTestId("cli-local-claude-code")).toHaveTextContent(
        "Mac: Signed in",
      ),
    );
    expect(loadCachedClis).toHaveBeenCalled();
    expect(screen.getByTestId("cli-remote-claude-code")).toHaveTextContent(
      "Server: Not installed",
    );
    expect(screen.getByTestId("cli-local-codex")).toHaveTextContent(
      "Mac: Installed",
    );
    expect(screen.getByTestId("cli-remote-codex")).toHaveTextContent(
      "Server: Signed in",
    );
    // One list, not a table per machine; icons come from HarnessIcons.
    expect(screen.queryByTestId("cli-machine-local")).toBeNull();
    const row = screen.getByTestId("cli-docker");
    expect(
      within(row).getByRole("img", { name: "Docker icon" }),
    ).toBeInTheDocument();
    for (const id of [
      "opencode",
      "cursor-cli",
      "antigravity",
      "terraform",
      "node",
    ]) {
      expect(screen.getByTestId(`cli-${id}`)).toBeInTheDocument();
    }
  });

  it("Rescan calls bridge.rescanClis and updates the pills", async () => {
    const user = userEvent.setup();
    const rescanClis = vi.fn(async (): Promise<UnifiedCliReport> => ({
      timed_out: false,
      clis: [
        {
          id: "gh",
          local: entry("gh", "signed_in"),
          remote: entry("gh", "not_installed"),
        },
      ],
    }));
    setup(true, { rescanClis });
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
      />,
    );
    await user.click(screen.getByTestId("scan-clis"));
    await waitFor(() => expect(rescanClis).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Mac: Signed in")).toBeInTheDocument();
    expect(screen.getByTestId("cli-remote-gh")).toHaveTextContent(
      "Server: Not installed",
    );
  });

  it("falls back to scanClis per machine, only This Mac when Server is not connected", async () => {
    const user = userEvent.setup();
    const bridge = setup(false);
    const spy = vi.spyOn(
      bridge as { scanClis: NonNullable<SpiritBridge["scanClis"]> },
      "scanClis",
    );
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
      />,
    );
    expect(screen.getByTestId("cli-remote-gh")).toHaveTextContent(
      "Server: Not connected",
    );
    await user.click(screen.getByTestId("scan-clis"));
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(1));
    expect(spy).toHaveBeenCalledWith("local");
    expect(
      await screen.findByTestId("cli-local-claude-code"),
    ).toHaveTextContent("Mac: Signed in");
  });

  it("hands a Set up / Fix prompt to chat without secrets and rescans after Add CLI", async () => {
    const user = userEvent.setup();
    const rescanClis = vi.fn(async (): Promise<UnifiedCliReport> => ({
      timed_out: false,
      clis: [
        {
          id: "codex",
          local: entry("codex", "not_signed_in"),
          remote: entry("codex", "not_installed"),
        },
      ],
    }));
    setup(true, { rescanClis });
    const onOpenChat = vi.fn();
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
        onOpenChat={onOpenChat}
      />,
    );
    await user.click(screen.getByTestId("scan-clis"));
    await user.click(await screen.findByTestId("cli-fix-codex"));
    expect(onOpenChat.mock.calls[0]![0]).toMatch(
      /Sign in to the Codex CLI on This Mac/,
    );
    expect(onOpenChat.mock.calls[0]![0]).not.toMatch(/token:/i);

    await user.click(screen.getByTestId("add-cli"));
    await user.type(screen.getByLabelText("CLI name"), "heroku");
    await user.click(screen.getByTestId("add-cli-chat"));
    expect(onOpenChat.mock.calls[1]![0]).toMatch(
      /Install the heroku CLI on This Mac/,
    );
    await waitFor(() => expect(rescanClis).toHaveBeenCalledTimes(2));
  });

  it("disables Rescan and states the limit when the bridge lacks the surface", () => {
    setup(true, {
      scanClis: undefined,
      rescanClis: undefined,
      loadCachedClis: undefined,
      listHarnessMcps: undefined,
      toggleHarnessMcp: undefined,
    });
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="clis"
      />,
    );
    expect(screen.getByTestId("scan-clis")).toBeDisabled();
  });
});

describe("Settings: Your MCPs", () => {
  const entries: HarnessConnectionEntry[] = [
    { id: "opencode", connection: "local", pinned: true },
    { id: "claude-code", connection: "both", pinned: false },
    { id: "codex", connection: "disconnected", pinned: false },
    { id: "gemini-cli", connection: "remote", pinned: false },
  ];
  const renderMcps = (onOpenChat?: () => void) =>
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="mcps"
        onOpenChat={onOpenChat}
      />,
    );

  it("lists only connected harnesses plus OpenCode and StackSpirit", async () => {
    setup(true, { loadCachedHarnesses: vi.fn(async () => entries) });
    renderMcps();
    expect(await screen.findByTestId("mcp-harness-claude-code")).toBeVisible();
    expect(screen.getByTestId("mcp-harness-opencode")).toBeInTheDocument();
    expect(screen.getByTestId("mcp-harness-stackspirit")).toBeInTheDocument();
    // Disconnected, and connected only to the Server while This Mac is shown.
    expect(screen.queryByTestId("mcp-harness-codex")).toBeNull();
    expect(screen.queryByTestId("mcp-harness-gemini-cli")).toBeNull();
    expect(screen.getByTestId("mcp-harness-badge-claude-code")).toHaveTextContent(
      "Both",
    );
    expect(screen.getByTestId("mcp-harness-badge-opencode")).toHaveTextContent(
      "Mac",
    );
  });

  it("falls back to harnesses with a config when connection state is unavailable", async () => {
    setup(true);
    renderMcps();
    expect(await screen.findByTestId("mcp-harness-claude-code")).toBeVisible();
    expect(screen.getByTestId("mcp-harness-codex")).toBeInTheDocument();
    expect(screen.getByTestId("mcp-harness-opencode")).toBeInTheDocument();
    expect(screen.getByTestId("mcp-harness-stackspirit")).toBeInTheDocument();
  });

  it("expands a harness to reveal its MCPs, then detaches and attaches through the bridge", async () => {
    const user = userEvent.setup();
    const bridge = setup(true, { loadCachedHarnesses: vi.fn(async () => entries) });
    const spy = vi.spyOn(
      bridge as {
        toggleHarnessMcp: NonNullable<SpiritBridge["toggleHarnessMcp"]>;
      },
      "toggleHarnessMcp",
    );
    renderMcps();
    const head = await screen.findByTestId("mcp-harness-toggle-claude-code");
    expect(head).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByTestId("mcp-claude-code-docs-search")).toBeNull();
    expect(head).toHaveTextContent(/\d+ MCPs? attached/);

    await user.click(head);
    expect(head).toHaveAttribute("aria-expanded", "true");
    const row = screen.getByTestId("mcp-claude-code-docs-search");
    expect(row).toHaveTextContent("Authorization");
    expect(within(row).getByRole("img", { name: /icon$/ })).toBeInTheDocument();

    await user.click(
      within(row).getByRole("button", {
        name: "Detach docs-search from Claude Code",
      }),
    );
    expect(spy).toHaveBeenCalledWith({
      target: "local",
      harness_id: "claude-code",
      server_name: "docs-search",
      enabled: false,
    });
    await waitFor(() =>
      expect(screen.queryByTestId("mcp-claude-code-docs-search")).toBeNull(),
    );

    await user.click(screen.getByTestId("mcp-attach-claude-code"));
    await waitFor(() =>
      expect(spy).toHaveBeenLastCalledWith(
        expect.objectContaining({ harness_id: "claude-code", enabled: true }),
      ),
    );
    await user.click(head);
    expect(head).toHaveAttribute("aria-expanded", "false");
  });

  it("asks chat to add an MCP from a harness dropdown and switches machine", async () => {
    const user = userEvent.setup();
    const bridge = setup(true, { loadCachedHarnesses: vi.fn(async () => entries) });
    const list = vi.spyOn(
      bridge as {
        listHarnessMcps: NonNullable<SpiritBridge["listHarnessMcps"]>;
      },
      "listHarnessMcps",
    );
    const onOpenChat = vi.fn();
    renderMcps(onOpenChat);
    await user.click(await screen.findByTestId("mcp-harness-toggle-opencode"));
    await user.click(screen.getByTestId("mcp-ask-chat-opencode"));
    expect(onOpenChat.mock.calls[0]![0]).toMatch(/OpenCode on This Mac/);

    await user.click(screen.getByRole("button", { name: "Studio VPS" }));
    await waitFor(() => expect(list).toHaveBeenCalledWith("home_vps"));
    expect(
      await screen.findByTestId("mcp-harness-gemini-cli"),
    ).toBeInTheDocument();
    await user.click(screen.getByTestId("mcp-setup-chat"));
    expect(onOpenChat.mock.calls[1]![0]).toMatch(/Studio VPS/);
  });
});

describe("Settings: Connect to StackSpirit", () => {
  it("shows one universal config with a Local / Account OAuth toggle and Copy config", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const onOpenChat = vi.fn();
    setup(true);
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="connect"
        onOpenChat={onOpenChat}
      />,
    );
    // No per-harness buttons.
    expect(screen.queryByRole("button", { name: /Install into/ })).toBeNull();
    expect(
      screen.queryByRole("button", { name: /Copy config for/ }),
    ).toBeNull();
    const snippet = screen.getByTestId("connect-config");
    expect(snippet).toHaveTextContent('"command": "stackspirit"');
    await user.click(screen.getByTestId("mcp-mode-remote"));
    expect(snippet).toHaveTextContent("https://mcp.stackspirit.io/mcp");
    expect(snippet).not.toHaveTextContent(/token|secret|key/i);
    await user.click(screen.getByTestId("copy-config"));
    expect(writeText).toHaveBeenCalledWith(snippet.textContent);
    expect(await screen.findByText("Copied")).toBeInTheDocument();
    await user.click(screen.getByTestId("connect-ask-chat"));
    expect(onOpenChat.mock.calls[0]![0]).toMatch(/StackSpirit MCP/);
  });

  it("verifies the stackspirit CLI through scanClis and offers chat when missing", async () => {
    const user = userEvent.setup();
    const onOpenChat = vi.fn();
    setup(true);
    render(
      <SettingsView
        theme="system"
        onTheme={() => undefined}
        initialSection="connect"
        onOpenChat={onOpenChat}
      />,
    );
    await user.click(screen.getByTestId("verify-cli"));
    expect(await screen.findByTestId("cli-missing")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Set up in Chat" }));
    expect(onOpenChat.mock.calls[0]![0]).toContain(
      "npm install -g stackspirit",
    );
  });
});
