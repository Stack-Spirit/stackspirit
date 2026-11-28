import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type {
  SpiritBridge,
  ToolsSurface,
  ToolsTarget,
  ToolsView,
} from "../../bridge/SpiritBridge";
import type {
  ConnectionSnapshot,
  HostProfile,
} from "../../bridge/wire";
import { resetCloudAccount } from "../../cloud/store";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { SettingsView } from "../../next/SettingsView";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const here = dirname(fileURLToPath(import.meta.url));
const bridges: SpiritBridge[] = [];
const AT = "2026-11-27T10:00:00.000Z";

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetCloudAccount();
  resetConversations();
  resetShellUi();
  resetFleetStore();
  delete (navigator as unknown as { clipboard?: Clipboard }).clipboard;
  delete document.documentElement.dataset.ui;
  delete document.documentElement.dataset.theme;
});

async function chooseSettingsMenu(
  user: ReturnType<typeof userEvent.setup>,
  name: string | RegExp,
) {
  await user.click(screen.getByTestId("settings-trigger"));
  await user.click(await screen.findByRole("menuitem", { name }));
}

async function renderShell() {
  resetFleetStore();
  resetConversations();
  resetShellUi();
  resetCloudAccount();
  const bridge = new MockBridge("busy");
  bridges.push(bridge);
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  return bridge;
}

function snapshot(state: ConnectionSnapshot["state"], hostId: string | null): ConnectionSnapshot {
  return {
    state,
    host_id: hostId,
    since: state === "connected" ? AT : null,
    latency: null,
    last_ok_at: state === "connected" ? AT : null,
    error: null,
  };
}

function host(): HostProfile {
  return {
    id: "host-settings",
    label: "Studio VPS",
    ssh: { user: "owner", host: "203.0.113.90", port: 22 },
    identity_file: null,
    vowp_home: null,
    default_project: null,
    host_key: {
      algorithm: "ssh-ed25519",
      sha256: "SHA256:settingsModalHost0000000000000000000000",
      pinned_at: AT,
    },
    created_at: AT,
    updated_at: AT,
    last_connected_at: AT,
  };
}

describe("Settings modal shell", () => {
  it("opens from the sidebar with a blurred backdrop, a focus trap and Esc/close", async () => {
    const user = userEvent.setup();
    await renderShell();
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();

    await chooseSettingsMenu(user, "Settings");
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(dialog).toHaveClass("nx-settings-modal");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(screen.getByTestId("settings-backdrop")).toBeInTheDocument();
    expect(screen.getByTestId("settings-view")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "General" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId("settings-pane-general")).toHaveTextContent("Theme");
    expect(dialog.contains(document.activeElement)).toBe(true);

    // Tab is trapped: many tabs later focus is still inside the dialog, never the page.
    for (let index = 0; index < 30; index += 1) await user.tab();
    expect(dialog.contains(document.activeElement)).toBe(true);

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument(),
    );

    await chooseSettingsMenu(user, "Settings");
    await user.click(await screen.findByTestId("settings-close"));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument(),
    );
  });

  it("switches every left-rail category, including Account and the account shortcut", async () => {
    const user = userEvent.setup();
    await renderShell();
    await chooseSettingsMenu(user, "Settings");
    const dialog = await screen.findByRole("dialog", { name: "Settings" });

    await user.click(within(dialog).getByRole("tab", { name: "Account" }));
    expect(within(dialog).getByTestId("settings-pane-account")).toHaveTextContent(
      "StackSpirit Account",
    );
    expect(within(dialog).getByTestId("settings-pane-account")).toHaveTextContent(
      "Managed Homes (EUR & USD)",
    );

    await user.click(within(dialog).getByRole("tab", { name: "Server & Machines" }));
    const server = within(dialog).getByTestId("settings-pane-server");
    expect(server).toHaveTextContent("Home server");
    expect(server).toHaveTextContent("Always-On Machines");
    expect(server).toHaveTextContent("Off-site encrypted backups");

    await user.click(within(dialog).getByRole("tab", { name: "Harnesses" }));
    expect(await within(dialog).findByTestId("harnesses-panel")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("tab", { name: "CLI Tools" }));
    expect(within(dialog).getByTestId("settings-cli-panel")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("tab", { name: "MCP" }));
    expect(within(dialog).getByTestId("settings-mcp-panel")).toBeInTheDocument();
    expect(within(dialog).queryByRole("tab", { name: /CLI & MCP/ })).toBeNull();

    await user.click(within(dialog).getByRole("tab", { name: "General" }));
    expect(within(dialog).getByRole("group", { name: "Theme" })).toBeInTheDocument();

    // Arrow keys move the tab selection and focus, like a vertical tablist.
    const general = within(dialog).getByRole("tab", { name: "General" });
    general.focus();
    await user.keyboard("{ArrowDown}");
    expect(within(dialog).getByRole("tab", { name: "Account" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(document.activeElement).toBe(
      within(dialog).getByRole("tab", { name: "Account" }),
    );

    await user.keyboard("{Escape}");
    await chooseSettingsMenu(user, /Sign in|Account/);
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Account" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});

function fakeTools() {
  const entry = (id: string, name: string, cli: boolean, mcp: boolean): ToolsView => ({
    id,
    name,
    category: "code_issues",
    description: `${name} test entry.`,
    cli: cli ? { binary: id, install_cmd: "", auth_cmd: "" } : null,
    mcp: mcp ? { transport: "http", command: "", args: [], url: "" } : null,
    builtin: true,
    target: "both",
    status: { mac: "connected", home: "not_connected" },
  });
  const connect = vi.fn(async (input: { id: string; target: ToolsTarget }) => ({
    id: input.id,
    target: input.target,
    status: { mac: "connected" as const, home: "needs_attention" as const },
    auth_started: false,
    browser_opened: false,
    forward_port: null,
    messages: ["Home sign-in needs attention."],
  }));
  const install = vi.fn(async (input: { client: string; mode: string }) => ({
    client: input.client as "cursor",
    mode: input.mode as "local",
    installed: true,
    message: "Added the StackSpirit entry.",
  }));
  const surface = {
    list: async () => ({
      tools: [
        entry("alpha", "Alpha", true, false),
        entry("beta", "Beta", false, true),
        entry("gamma", "Gamma", true, true),
      ],
      warnings: [],
      home_connected: true,
    }),
    connect,
    installStackspiritMcp: install,
    probe: vi.fn(),
    saveCustom: vi.fn(),
    deleteCustom: vi.fn(),
  } as unknown as ToolsSurface;
  return { surface, connect, install };
}

async function installToolsBridge(connectedHome: boolean, tools?: ToolsSurface) {
  const mock = new MockBridge("busy");
  bridges.push(mock);
  const bridge = {
    ...mock,
    kind: "tauri" as const,
    preview: false,
    tools,
  } as unknown as SpiritBridge;
  if (!tools) delete (bridge as unknown as { tools?: unknown }).tools;
  resetFleetStore();
  useFleetStore.setState({
    bridge,
    preview: false,
    status: "ready",
    connection: snapshot(connectedHome ? "connected" : "disconnected", connectedHome ? "host-settings" : null),
    hosts: [host()],
    hostsLoaded: true,
    selectedHostId: "host-settings",
  });
}

describe("CLI Tools and MCP tabs", () => {
  it("CLI Tools lists only CLI entries and connects through bridge.tools", async () => {
    const user = userEvent.setup();
    const fake = fakeTools();
    await installToolsBridge(true, fake.surface);
    render(<SettingsView theme="system" onTheme={() => undefined} initialSection="cli" />);

    expect(await screen.findByTestId("tool-alpha")).toBeInTheDocument();
    expect(screen.getByTestId("tool-gamma")).toBeInTheDocument();
    expect(screen.queryByTestId("tool-beta")).toBeNull();
    expect(screen.queryByTestId("mcp-mode-local")).toBeNull();
    expect(screen.getByTestId("dot-mac-alpha")).toHaveAccessibleName("Mac connected");

    await user.click(screen.getByRole("button", { name: "Connect Alpha" }));
    expect(fake.connect).toHaveBeenCalledWith({ id: "alpha", target: "both" });
    await waitFor(() =>
      expect(screen.getByTestId("dot-home-alpha")).toHaveAccessibleName(
        "Home needs attention",
      ),
    );
    expect(screen.getByTestId("connect-note-alpha")).toHaveTextContent(
      "Home sign-in needs attention.",
    );
  });

  it("MCP lists MCP entries and installs StackSpirit MCP through the bridge", async () => {
    const user = userEvent.setup();
    const fake = fakeTools();
    await installToolsBridge(true, fake.surface);
    render(<SettingsView theme="system" onTheme={() => undefined} initialSection="mcp" />);

    expect(await screen.findByTestId("tool-beta")).toBeInTheDocument();
    expect(screen.queryByTestId("tool-alpha")).toBeNull();
    for (const label of [
      "Claude Desktop",
      "Claude Code",
      "Antigravity Desktop",
      "Cursor",
      "OpenCode",
    ]) {
      expect(screen.getByRole("button", { name: `Install into ${label}` })).toBeEnabled();
    }
    await user.click(screen.getByTestId("mcp-mode-remote"));
    await user.click(screen.getByRole("button", { name: "Install into Cursor" }));
    expect(fake.install).toHaveBeenCalledWith({ client: "cursor", mode: "remote" });
  });

  it("keeps the Home target unavailable without a connected Home", async () => {
    const fake = fakeTools();
    await installToolsBridge(false, fake.surface);
    render(<SettingsView theme="system" onTheme={() => undefined} initialSection="cli" />);

    expect(await screen.findByTestId("home-unavailable")).toHaveTextContent(
      "this Mac only",
    );
    expect(screen.getByRole("combobox", { name: "Target for Alpha" })).toHaveValue("local");
  });

  it("shows the typed error when a preview bridge refuses Connect", async () => {
    const user = userEvent.setup();
    const mock = new MockBridge("busy");
    bridges.push(mock);
    const bridge = { ...mock, kind: "mock" as const } as unknown as SpiritBridge;
    resetFleetStore();
    useFleetStore.setState({
      bridge,
      preview: true,
      status: "ready",
      connection: snapshot("disconnected", null),
      hosts: [host()],
      hostsLoaded: true,
      selectedHostId: "host-settings",
    });
    render(<SettingsView theme="system" onTheme={() => undefined} initialSection="cli" />);

    await user.click(await screen.findByRole("button", { name: "Connect GitHub" }));
    expect(await screen.findByTestId("connect-error-github")).toHaveTextContent(
      /preview_unavailable/,
    );
    expect(screen.getByTestId("dot-mac-github")).toHaveAccessibleName("Mac not connected");
  });

  it("states the limit without a tools surface and never enables Connect", async () => {
    await installToolsBridge(false);
    render(<SettingsView theme="system" onTheme={() => undefined} initialSection="mcp" />);

    expect(await screen.findByTestId("tools-unavailable")).toHaveTextContent(
      /does not expose/,
    );
    expect(screen.getByRole("button", { name: "Connect GitHub" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Install into Cursor" })).toBeDisabled();
  });
});

describe("Settings appearance contracts", () => {
  it("keeps the OpenCode provider list inside a 240px internal scroll region", () => {
    const css = readFileSync(resolve(here, "../../next/theme.css"), "utf8");
    expect(css).toMatch(
      /\.nx-harness__provider-scroll\s*\{[^}]*max-height:\s*240px;/s,
    );
    expect(css).toMatch(
      /\.nx-harness__provider-scroll\s*\{[^}]*overflow-y:\s*auto;/s,
    );
    expect(css).toMatch(
      /\.nx-settings-backdrop\s*\{[^}]*backdrop-filter:\s*blur\(9px\)/s,
    );
  });
});
