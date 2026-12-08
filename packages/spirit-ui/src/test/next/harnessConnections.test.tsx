import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { HarnessConnectionEntry, HarnessManifest } from "../../bridge/wire";
import {
  BRAND_ICON_IDS,
  BrandIcon,
  CLI_ICON_IDS,
  HARNESS_ICON_IDS,
} from "../../next/HarnessIcons";
import type { HarnessesBridge, HarnessesSurface } from "../../next/HarnessesPanel";
import { HarnessesPanel } from "../../next/HarnessesPanel";

function mk(id: string, name: string, builtin = true): HarnessManifest {
  return {
    id,
    name,
    binary: id,
    install_cmd: "",
    auth_cmd: `${id} login`,
    protocol: "acp",
    surface: "orchestrator_and_workers",
    supports_embedded_chat: true,
    auth_modes: ["api_key"],
    tos_note: "",
    docs_url: "",
    oauth_callback_port: null,
    builtin,
  } as HarnessManifest;
}

const MANIFESTS = [
  mk("grok-build", "Grok Build"),
  mk("claude-code", "Claude Code"),
  mk("opencode", "OpenCode"),
  mk("codex", "Codex"),
];

function setup(entries: HarnessConnectionEntry[], opts: { home?: boolean } = {}) {
  const surface: HarnessesSurface = {
    list: vi.fn(async () => ({ harnesses: MANIFESTS, warnings: [] })),
    saveCustom: vi.fn(),
    deleteCustom: vi.fn(),
    probe: vi.fn(() => new Promise(() => undefined)),
    connectStart: vi.fn(async ({ id, target }) => ({
      harness_id: id,
      target,
      terminal_id: null,
      command: null,
      auth_started: true,
      browser_opened: false,
      forward_port: null,
      message: "Started.",
    })),
  } as unknown as HarnessesSurface;
  const loadCachedHarnesses = vi.fn(async () => entries);
  const probeHarnesses = vi.fn(async () => entries);
  const disconnectHarness = vi.fn(async () => [
    { id: "claude-code", connection: "disconnected", pinned: false } as HarnessConnectionEntry,
  ]);
  const bridge: HarnessesBridge = {
    kind: "tauri",
    preview: false,
    harnesses: surface,
    loadCachedHarnesses,
    probeHarnesses,
    disconnectHarness,
  };
  render(<HarnessesPanel bridge={bridge} homeConnected={opts.home ?? true} />);
  return { surface, loadCachedHarnesses, probeHarnesses, disconnectHarness };
}

const entries: HarnessConnectionEntry[] = [
  { id: "opencode", connection: "both", pinned: true },
  { id: "claude-code", connection: "local", pinned: false },
  { id: "codex", connection: "disconnected", pinned: false },
];

describe("Harness connections", () => {
  it("pins OpenCode first, connected on both, with no Disconnect", async () => {
    setup(entries);
    const list = await screen.findByTestId("harnesses-list");
    const first = list.querySelector(":scope > li");
    expect(first).toHaveAttribute("data-testid", "harness-opencode");
    const card = screen.getByTestId("harness-opencode");
    expect(within(card).getByTestId("harness-opencode-badge-local")).toBeInTheDocument();
    expect(within(card).getByTestId("harness-opencode-badge-remote")).toBeInTheDocument();
    expect(within(card).queryByRole("button", { name: /Disconnect/ })).toBeNull();
    expect(within(card).queryByTestId("harness-opencode-target")).toBeNull();
  });

  it("loads persisted state on mount and shows machine badges", async () => {
    const { loadCachedHarnesses } = setup(entries);
    const claude = await screen.findByTestId("harness-claude-code");
    await waitFor(() =>
      expect(within(claude).getByTestId("harness-claude-code-badge-local")).toBeInTheDocument(),
    );
    expect(loadCachedHarnesses).toHaveBeenCalled();
    expect(within(claude).queryByTestId("harness-claude-code-badge-remote")).toBeNull();
    const codex = screen.getByTestId("harness-codex");
    expect(within(codex).getByTestId("harness-codex-badge-none")).toBeInTheDocument();
  });

  it("defaults the target dropdown to Both and offers Server only when connected", async () => {
    setup(entries, { home: true });
    const select = (await screen.findByTestId("harness-codex-target")) as HTMLSelectElement;
    expect(select.value).toBe("both");
    expect(Array.from(select.options).map((o) => o.text)).toEqual([
      "Both",
      "This Mac",
      "Server",
    ]);
  });

  it("omits the Server option without a server", async () => {
    setup(entries, { home: false });
    const select = (await screen.findByTestId("harness-codex-target")) as HTMLSelectElement;
    expect(Array.from(select.options).map((o) => o.text)).toEqual(["Both", "This Mac"]);
  });

  it("connects each missing side for Both and disconnects with the chosen scope", async () => {
    const user = userEvent.setup();
    const { surface, disconnectHarness } = setup(entries);
    await user.click(await screen.findByTestId("harness-codex-connect"));
    await waitFor(() =>
      expect(surface.connectStart).toHaveBeenCalledWith({ id: "codex", target: "local" }),
    );
    await waitFor(() =>
      expect(surface.connectStart).toHaveBeenCalledWith({ id: "codex", target: "home_vps" }),
    );

    const claude = await screen.findByTestId("harness-claude-code");
    await user.selectOptions(within(claude).getByTestId("harness-claude-code-target"), "local");
    await user.click(await within(claude).findByTestId("harness-claude-code-disconnect"));
    expect(disconnectHarness).toHaveBeenCalledWith({ id: "claude-code", target: "local" });
  });

  it("rescan re-probes through the bridge", async () => {
    const user = userEvent.setup();
    const { probeHarnesses } = setup(entries);
    await user.click(await screen.findByTestId("harnesses-rescan"));
    await waitFor(() => expect(probeHarnesses).toHaveBeenCalled());
  });
});

describe("HarnessIcons", () => {
  it("bundles every required harness, CLI and MCP mark", () => {
    for (const id of [
      "opencode", "claude-code", "codex", "cursor-cli", "antigravity",
      "gemini-cli", "grok-build", "stackspirit",
    ]) {
      expect(HARNESS_ICON_IDS).toContain(id);
    }
    for (const id of [
      "gh", "git", "docker", "supabase", "stripe", "vercel", "aws", "gcloud", "fly",
      "kubectl", "terraform", "pnpm", "uv", "node", "cargo", "bun", "python3",
    ]) {
      expect(CLI_ICON_IDS).toContain(id);
    }
    expect(BRAND_ICON_IDS).toContain("mcp");
  });

  it("renders local inline SVG only, with no external URLs", () => {
    for (const id of BRAND_ICON_IDS) {
      const { container, unmount } = render(<BrandIcon id={id} name={id} />);
      const svg = container.querySelector("svg")!;
      expect(svg).toHaveAttribute("data-icon", id);
      expect(svg.innerHTML).not.toMatch(/https?:|<image|<use|href=/);
      unmount();
    }
    const { container } = render(<BrandIcon id="mystery" name="Mystery" />);
    expect(container.querySelector("svg")).toHaveAttribute("data-icon", "custom");
  });
});
