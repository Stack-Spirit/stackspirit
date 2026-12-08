import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

// jsdom has no canvas/layout, so xterm.js is replaced by a recording fake.
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    cols = 100;
    rows = 30;
    loadAddon() {}
    open() {}
    write() {}
    onData() {
      return { dispose() {} };
    }
    onResize() {
      return { dispose() {} };
    }
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/addon-web-links", () => ({ WebLinksAddon: class {} }));
vi.mock("@xterm/addon-webgl", () => ({ WebglAddon: class {} }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

import type { SpiritError } from "../../bridge/errors";
import type { TerminalBridge } from "../../bridge/SpiritBridge";
import type {
  EngineProvider,
  HarnessConnectOutcome,
  HarnessManifest,
  HarnessProbe,
  HarnessProbeReport,
  HarnessTarget,
} from "../../bridge/wire";
import {
  buildManifestCatalog,
  buildOpenCodeCatalog,
  filterProviders,
  hasUsableProvider,
} from "../../domain/providerCatalog";
import type {
  HarnessManifest as PanelManifest,
  HarnessesBridge,
} from "../../next/HarnessesPanel";
import { HarnessesPanel } from "../../next/HarnessesPanel";

const OPENCODE: PanelManifest = {
  id: "opencode",
  name: "OpenCode",
  binary: "opencode",
  install_cmd: "curl -fsSL https://opencode.ai/install | bash",
  auth_cmd: "opencode auth login",
  protocol: "opencode-http",
  surface: "orchestrator_and_workers",
  supports_embedded_chat: true,
  auth_modes: ["api_key"],
  tos_note: "BYOK",
  docs_url: "https://opencode.ai/docs/",
  oauth_callback_port: null,
  builtin: true,
};
const CLAUDE: PanelManifest = {
  ...OPENCODE,
  id: "claude-code",
  name: "Claude Code",
  binary: "claude",
  auth_cmd: "claude auth login",
  protocol: "stream-json",
  surface: "workers_only_terminal",
  supports_embedded_chat: false,
  auth_modes: ["subscription"],
};

function probe(
  item: HarnessManifest,
  target: HarnessTarget,
  overrides: Partial<HarnessProbe> = {},
): HarnessProbe {
  return {
    harness_id: item.id,
    target,
    protocol: item.protocol,
    supports_embedded_chat: item.supports_embedded_chat,
    binary: "found",
    version: "1.0.0",
    auth: "unknown",
    auth_detail: "The sign-in status could not be proven non-interactively.",
    readiness: "unknown",
    oauth_callback_port: null,
    requires_loopback_forward: false,
    warnings: [],
    ...overrides,
  };
}

function report(p: HarnessProbe): HarnessProbeReport {
  return {
    probe: p,
    plan: {
      install_command: null,
      auth_command: "login",
      requires_loopback_forward: false,
      forward_port: null,
    },
  };
}

const FREE: EngineProvider = {
  id: "opencode",
  label: "OpenCode",
  connected: true,
  model_count: 4,
  free_model_count: 4,
};
const ANTHROPIC: EngineProvider = {
  id: "anthropic",
  label: "Anthropic",
  connected: false,
  model_count: 6,
  free_model_count: 0,
};
const OPENAI: EngineProvider = {
  id: "openai",
  label: "OpenAI",
  connected: false,
  model_count: 9,
  free_model_count: 0,
};

describe("provider catalog", () => {
  it("orders free-connected first, then connected, then available, and never guesses", () => {
    const catalog = buildOpenCodeCatalog({
      target: "local",
      engineProviders: [OPENAI, { ...ANTHROPIC, connected: true }, FREE],
      probe: null,
    });
    expect(catalog.map((entry) => [entry.id, entry.state, entry.authMode])).toEqual([
      ["opencode", "connected", "free"],
      ["anthropic", "connected", "api_key"],
      ["openai", "available", "api_key"],
    ]);
    expect(hasUsableProvider(catalog)).toBe(true);
    expect(
      hasUsableProvider(
        buildOpenCodeCatalog({ target: "local", engineProviders: [OPENAI], probe: null }),
      ),
    ).toBe(false);
  });

  it("searches name and id", () => {
    const catalog = buildOpenCodeCatalog({
      target: "local",
      engineProviders: [FREE, ANTHROPIC, OPENAI],
      probe: null,
    });
    expect(filterProviders(catalog, "anth").map((entry) => entry.id)).toEqual(["anthropic"]);
    expect(filterProviders(catalog, "OPENAI").map((entry) => entry.id)).toEqual(["openai"]);
    expect(filterProviders(catalog, "zzz")).toEqual([]);
  });

  it("takes connected only from a configured probe's provider names", () => {
    const proven = buildOpenCodeCatalog({
      target: "home_vps",
      engineProviders: [FREE],
      probe: probe(OPENCODE, "home_vps", { auth: "configured", auth_providers: ["OpenAI"] }),
    });
    expect(proven.map((entry) => [entry.name, entry.state])).toEqual([["OpenAI", "connected"]]);
    const unproven = buildOpenCodeCatalog({
      target: "home_vps",
      engineProviders: [],
      probe: probe(OPENCODE, "home_vps", { auth: "unknown", auth_providers: ["OpenAI"] }),
    });
    expect(unproven).toEqual([]);
  });

  it("derives a non-OpenCode catalog from the manifest and probe", () => {
    expect(buildManifestCatalog(CLAUDE, probe(CLAUDE, "local", { auth: "configured" }))[0]).toMatchObject({
      authMode: "subscription",
      state: "connected",
    });
    expect(buildManifestCatalog(CLAUDE, probe(CLAUDE, "local"))[0]?.state).toBe("available");
    expect(
      buildManifestCatalog(CLAUDE, probe(CLAUDE, "local", { binary: "missing" }))[0]?.state,
    ).toBe("unavailable");
  });
});

interface Harness {
  bridge: HarnessesBridge;
  connectStart: ReturnType<typeof vi.fn>;
  connectFinish: ReturnType<typeof vi.fn>;
  exit: (code: number | null) => void;
  setProviders: (providers: EngineProvider[]) => void;
}

function setup(options: {
  providers: EngineProvider[];
  outcome: (target: HarnessTarget, id: string) => HarnessConnectOutcome;
}): Harness {
  let providers = options.providers;
  let keys: { provider: string; state: string; last_checked_at: number | null }[] = [];
  const exits: ((id: string, code: number | null) => void)[] = [];
  const terminal = {
    onData: () => () => undefined,
    onExit: (listener: (id: string, code: number | null) => void) => {
      exits.push(listener);
      return () => undefined;
    },
    write: vi.fn(async () => undefined),
    resize: vi.fn(async () => undefined),
    close: vi.fn(async () => undefined),
  } as unknown as TerminalBridge;
  const manifests = [OPENCODE, CLAUDE];
  const connectStart = vi.fn(async ({ id, target }: { id: string; target: HarnessTarget }) => ({
    harness_id: id,
    target,
    auth_started: true,
    browser_opened: false,
    forward_port: null,
    terminal_id: `term-${id}-${target}`,
    command: manifests.find((item) => item.id === id)?.auth_cmd ?? null,
    message: "Running login in a terminal.",
  }));
  const connectFinish = vi.fn(
    async ({ id, target }: { id: string; target: HarnessTarget; exit_code: number | null }) =>
      options.outcome(target, id),
  );
  const bridge = {
    kind: "tauri",
    preview: false,
    terminal,
    engine: {
      status: async () => ({
        state: { state: "running" },
        selected_model: null,
        providers,
      }),
      keyStatus: async () => keys,
      models: async () => [],
      storeKey: vi.fn(async (provider: string) => {
        keys = [{ provider, state: "saved", last_checked_at: null }];
        providers = providers.map((item) =>
          item.id === provider ? { ...item, connected: true } : item,
        );
      }),
      verifyKey: async (provider: string) => ({
        provider,
        state: "saved",
        last_checked_at: 1,
      }),
    },
    harnesses: {
      list: async () => ({ harnesses: manifests, warnings: [] }),
      saveCustom: async (m: HarnessManifest) => m,
      deleteCustom: async () => true,
      probe: async ({ id, target }: { id: string; target: HarnessTarget }) =>
        report(probe(manifests.find((m) => m.id === id) as HarnessManifest, target)),
      connectStart,
      connectFinish,
    },
  } as unknown as HarnessesBridge;
  return {
    bridge,
    connectStart,
    connectFinish,
    exit: (code) => {
      const last = connectStart.mock.calls.at(-1)?.[0] as
        | { id: string; target: string }
        | undefined;
      const id = last ? `term-${last.id}-${last.target}` : "";
      act(() => {
        for (const listener of exits) listener(id, code);
      });
    },
    setProviders: (next) => {
      providers = next;
    },
  };
}

describe("harness provider surface", () => {
  const ok = (target: HarnessTarget, id: string): HarnessConnectOutcome => ({
    exited_ok: true,
    error: null,
    report: report(probe(id === "opencode" ? OPENCODE : CLAUDE, target)),
  });

  async function openAdd(user: ReturnType<typeof userEvent.setup>) {
    const opencode = await screen.findByTestId("harness-opencode");
    await within(opencode).findByTestId("harness-opencode-engine-state");
    await user.click(within(opencode).getByRole("button", { name: "Add provider" }));
    return { opencode, dialog: await screen.findByRole("dialog", { name: "Add provider" }) };
  }

  it("lists only connected providers in the card and the rest in the add popup", async () => {
    const user = userEvent.setup();
    const h = setup({ providers: [OPENAI, ANTHROPIC, FREE], outcome: ok });
    render(<HarnessesPanel bridge={h.bridge} />);
    const opencode = await screen.findByTestId("harness-opencode");
    await waitFor(() => expect(within(opencode).getByTestId("opencode-provider-opencode")).toBeTruthy());
    expect(within(opencode).queryByTestId("harness-opencode-provider-browser")).toBeNull();
    expect(within(opencode).queryByTestId("harness-opencode-provider-scroll")).toBeNull();
    expect(opencode.querySelectorAll(".ui-scroll")).toHaveLength(0);
    const rows = within(opencode).getAllByTestId(/^opencode-provider-/);
    for (const row of rows) expect(row).toHaveAttribute("data-state", "connected");
    const first = rows[0];
    expect(first).toHaveAttribute("data-testid", "opencode-provider-opencode");
    expect(first).toHaveTextContent("4 models");
    expect(first).toHaveTextContent("Free");
    expect(within(opencode).queryByTestId("opencode-provider-anthropic")).toBeNull();

    const { dialog } = await openAdd(user);
    expect(within(dialog).getByTestId("opencode-provider-anthropic")).toHaveAttribute(
      "data-state",
      "available",
    );
    expect(within(dialog).queryByTestId("opencode-provider-opencode")).toBeNull();
    await user.type(within(dialog).getByRole("searchbox"), "open");
    const ids = within(dialog)
      .getAllByTestId(/^opencode-provider-/)
      .map((row) => row.getAttribute("data-testid"));
    expect(ids).toContain("opencode-provider-openai");
    expect(ids).not.toContain("opencode-provider-anthropic");
  });

  it("groups the add popup under headings in its single region and uses EmptyState", async () => {
    const user = userEvent.setup();
    const h = setup({ providers: [OPENAI, ANTHROPIC, FREE], outcome: ok });
    render(<HarnessesPanel bridge={h.bridge} />);
    const { opencode, dialog } = await openAdd(user);
    expect(within(opencode).getByRole("group", { name: /^Connected/ })).toBeTruthy();
    expect(within(dialog).getByRole("group", { name: "Available" })).toBeTruthy();
    expect(dialog.querySelectorAll(".ui-scroll")).toHaveLength(1);
    await user.type(within(dialog).getByRole("searchbox"), "zzzz-none");
    expect(dialog.querySelector(".ui-empty")).not.toBeNull();
    expect(within(dialog).getByText("No provider matches that search")).toBeTruthy();
  });

  it("a provider action never builds a harness login", async () => {
    const user = userEvent.setup();
    const h = setup({ providers: [ANTHROPIC], outcome: ok });
    render(<HarnessesPanel bridge={h.bridge} />);
    const { dialog } = await openAdd(user);
    const row = await within(dialog).findByTestId("opencode-provider-anthropic");
    expect(within(row).queryByRole("button", { name: /^Connect on/ })).toBeNull();
    await user.click(within(row).getByRole("button", { name: "Add key for Anthropic" }));
    expect(screen.queryByTestId("harness-login-terminal")).toBeNull();
    expect(h.connectStart).not.toHaveBeenCalled();
    const keyDialog = await screen.findByRole("dialog", { name: "Connect Anthropic" });
    const secret = ["sk", "ant", "providerOnly123456"].join("-");
    await user.type(within(keyDialog).getByLabelText("API key for Anthropic"), secret);
    await user.click(within(keyDialog).getByRole("button", { name: "Save key" }));
    await screen.findByTestId("harness-opencode-provider-notice");
    expect(h.connectStart).not.toHaveBeenCalled();
    expect(h.connectFinish).not.toHaveBeenCalled();
  });

  it("saving a key moves the provider into the connected list", async () => {
    const user = userEvent.setup();
    const h = setup({ providers: [ANTHROPIC], outcome: ok });
    render(<HarnessesPanel bridge={h.bridge} />);
    const { opencode, dialog } = await openAdd(user);
    const row = await within(dialog).findByTestId("opencode-provider-anthropic");
    expect(row).toHaveAttribute("data-state", "available");
    await user.click(within(row).getByRole("button", { name: "Add key for Anthropic" }));
    const keyDialog = await screen.findByRole("dialog", { name: "Connect Anthropic" });
    const secret = ["sk", "ant", "flipKey123456"].join("-");
    await user.type(within(keyDialog).getByLabelText("API key for Anthropic"), secret);
    await user.click(within(keyDialog).getByRole("button", { name: "Save key" }));
    await waitFor(() =>
      expect(within(opencode).getByTestId("opencode-provider-anthropic")).toHaveAttribute(
        "data-state",
        "connected",
      ),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.body.innerHTML).not.toContain(secret);
  });

  it("harness Sign in still opens the login terminal", async () => {
    const user = userEvent.setup();
    const h = setup({ providers: [ANTHROPIC], outcome: ok });
    render(<HarnessesPanel bridge={h.bridge} homeConnected homeLabel="Studio VPS" />);
    const opencode = await screen.findByTestId("harness-opencode");
    await user.click(await within(opencode).findByRole("button", { name: "Sign in" }));
    expect(h.connectStart).toHaveBeenLastCalledWith({ id: "opencode", target: "local" });
    expect(await screen.findByTestId("harness-login-terminal")).toBeTruthy();
    expect(screen.getByTestId("harness-login")).toHaveTextContent("opencode auth login");

    await user.click(within(opencode).getByRole("button", { name: "Sign in on Studio VPS" }));
    expect(h.connectStart).toHaveBeenLastCalledWith({ id: "opencode", target: "home_vps" });

    const claude = screen.getByTestId("harness-claude-code");
    await user.click(within(claude).getByRole("button", { name: "Sign in" }));
    expect(h.connectStart).toHaveBeenLastCalledWith({ id: "claude-code", target: "local" });
    expect(await screen.findByTestId("harness-login")).toHaveTextContent("claude auth login");
  });

  it("a failed harness login surfaces a typed error and leaves providers unchanged", async () => {
    const user = userEvent.setup();
    const error: SpiritError = {
      code: "refused",
      message: "OpenCode sign-in exited with status 1",
      hint: "Press Connect to try again.",
      retryable: false,
    };
    const h = setup({
      providers: [ANTHROPIC],
      outcome: (target) => ({ exited_ok: false, error, report: report(probe(OPENCODE, target)) }),
    });
    render(<HarnessesPanel bridge={h.bridge} />);
    const opencode = await screen.findByTestId("harness-opencode");
    await user.click(await within(opencode).findByRole("button", { name: "Sign in" }));
    await screen.findByTestId("harness-login-terminal");
    h.exit(1);
    expect(await screen.findByRole("alert")).toHaveTextContent("exited with status 1");
    expect(screen.queryByTestId("opencode-provider-anthropic")).toBeNull();
  });
});
