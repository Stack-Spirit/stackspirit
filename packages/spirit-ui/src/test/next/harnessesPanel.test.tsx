import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type {
  HarnessListView,
  HarnessManifest,
  HarnessProbeReport,
  HarnessTarget,
  HarnessesBridge,
  HarnessesSurface,
} from "../../next/HarnessesPanel";
import { ADD_HARNESS_PROMPT, HARNESSES_BANNER, HarnessesPanel } from "../../next/HarnessesPanel";

function manifest(overrides: Partial<HarnessManifest> & { id: string }): HarnessManifest {
  return {
    name: "OpenCode",
    binary: "opencode",
    install_cmd: "curl -fsSL https://opencode.ai/install | bash",
    auth_cmd: "opencode auth login",
    protocol: "opencode-http",
    surface: "orchestrator_and_workers",
    supports_embedded_chat: true,
    auth_modes: ["api_key"],
    tos_note: "BYOK: provider billing and terms apply.",
    docs_url: "https://opencode.ai/docs/",
    oauth_callback_port: null,
    builtin: true,
    ...overrides,
  };
}

function probeReport(
  item: HarnessManifest,
  target: HarnessTarget,
  overrides: Partial<HarnessProbeReport["probe"]> = {},
): HarnessProbeReport {
  const binary = overrides.binary ?? "found";
  return {
    probe: {
      harness_id: item.id,
      target,
      protocol: item.protocol,
      supports_embedded_chat: item.supports_embedded_chat,
      binary,
      version: binary === "found" ? `${item.binary} 1.2.3` : null,
      auth: binary === "found" ? "configured" : "unknown",
      auth_detail:
        binary === "found"
          ? "A stored sign-in was reported. No key or token value was read."
          : "Skipped because the harness binary was not found.",
      readiness: binary === "found" ? "ready" : "install_required",
      oauth_callback_port: item.oauth_callback_port,
      requires_loopback_forward:
        target === "home_vps" && item.oauth_callback_port !== null,
      warnings: [],
      ...overrides,
    },
    plan: {
      install_command: binary === "missing" ? item.install_cmd : null,
      auth_command: item.auth_cmd || null,
      requires_loopback_forward:
        target === "home_vps" && item.oauth_callback_port !== null,
      forward_port:
        target === "home_vps" && item.oauth_callback_port !== null
          ? item.oauth_callback_port
          : null,
    },
  };
}

interface FakeOptions {
  initial?: HarnessManifest[];
  warnings?: string[];
  listError?: Error;
  probeError?: Error;
  connectError?: Error;
}

function fakeHarnesses(options: FakeOptions = {}) {
  let harnesses = options.initial ?? [
    manifest({ id: "opencode" }),
    manifest({
      id: "claude-code",
      name: "Claude Code",
      binary: "claude",
      auth_cmd: "claude auth login",
      protocol: "stream-json",
      surface: "workers_only_terminal",
      auth_modes: ["api_key", "subscription"],
      tos_note:
        "Workers only: StackSpirit never wraps this consumer sign-in. API-key use is billed under Anthropic's commercial API terms. Subscription sign-in is governed by Anthropic's Consumer Terms.",
      docs_url: "https://docs.anthropic.com/en/docs/claude-code",
      oauth_callback_port: 54545,
      supports_embedded_chat: false,
    }),
    manifest({
      id: "aider",
      name: "Aider",
      binary: "aider",
      protocol: "cli-pty",
      surface: "workers_only_terminal",
      supports_embedded_chat: false,
      auth_modes: ["api_key"],
      auth_cmd: "",
      tos_note: "BYOK: Aider uses the provider API key you configure.",
      docs_url: "https://aider.chat/docs/",
      builtin: true,
    }),
  ];

  const list = vi.fn(async (): Promise<HarnessListView> => {
    if (options.listError) throw options.listError;
    return { harnesses: [...harnesses], warnings: options.warnings ?? [] };
  });
  const saveCustom = vi.fn(async (next: HarnessManifest) => {
    harnesses = [...harnesses.filter((item) => item.id !== next.id), next];
    return next;
  });
  const deleteCustom = vi.fn(async (id: string) => {
    const before = harnesses.length;
    harnesses = harnesses.filter((item) => item.id !== id);
    return harnesses.length !== before;
  });
  const probe = vi.fn(async ({
    id,
    target,
  }: {
    id: string;
    target: HarnessTarget;
  }): Promise<HarnessProbeReport> => {
    if (options.probeError) throw options.probeError;
    const item = harnesses.find((candidate) => candidate.id === id);
    if (!item) throw new Error(`missing harness ${id}`);
    return probeReport(item, target);
  });
  const connectStart = vi.fn(
    async ({ id, target }: { id: string; target: HarnessTarget }) => {
      if (options.connectError) throw options.connectError;
      const item = harnesses.find((candidate) => candidate.id === id);
      if (!item) throw new Error(`missing harness ${id}`);
      return {
        harness_id: id,
        target,
        terminal_id: null,
        command: null,
        auth_started: true,
        browser_opened: true,
        forward_port:
          target === "home_vps" ? item.oauth_callback_port : null,
        message: `Started ${item.auth_cmd || item.binary}. Opened the sign-in in your browser.`,
      };
    },
  );

  const surface: HarnessesSurface = {
    list,
    saveCustom,
    deleteCustom,
    probe,
    connectStart,
  };
  return { surface, list, saveCustom, deleteCustom, probe, connectStart };
}

function bridge(
  surface: HarnessesSurface | undefined,
  kind: HarnessesBridge["kind"] = "tauri",
  preview = false,
): HarnessesBridge {
  return { kind, preview, harnesses: surface };
}

describe("HarnessesPanel", () => {
  it("renders no Chat transport block and shows the short orchestration banner", async () => {
    const fake = fakeHarnesses();
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    await screen.findByTestId("harness-opencode");
    expect(screen.queryByText(/Chat transport/i)).toBeNull();
    expect(screen.queryByText(/Default chat harness/i)).toBeNull();
    expect(screen.queryByTestId("harness-chat-transport-note")).toBeNull();
    expect(screen.getByTestId("harnesses-banner")).toHaveTextContent(HARNESSES_BANNER);
    expect(HARNESSES_BANNER).toContain("StackSpirit MCP");
  });

  it("orders harnesses by popularity with custom harnesses last", async () => {
    const mk = (id: string, name: string, extra: Partial<HarnessManifest> = {}) =>
      manifest({ id, name, binary: id, ...extra });
    const initial = [
      mk("my-custom", "My Custom", { builtin: false }),
      mk("grok-build", "Grok Build"),
      mk("gemini-cli", "Gemini CLI"),
      mk("opencode", "OpenCode"),
      mk("antigravity", "Antigravity"),
      mk("cursor-cli", "Cursor"),
      mk("codex", "Codex"),
      mk("claude-code", "Claude Code"),
    ];
    const fake = fakeHarnesses({ initial });
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    const list = await screen.findByTestId("harnesses-list");
    const ids = Array.from(list.querySelectorAll(":scope > li")).map((node) =>
      node.getAttribute("data-testid"),
    );
    expect(ids).toEqual([
      "harness-opencode",
      "harness-claude-code",
      "harness-codex",
      "harness-cursor-cli",
      "harness-antigravity",
      "harness-gemini-cli",
      "harness-grok-build",
      "harness-my-custom",
    ]);
    for (const id of ["claude-code", "codex", "cursor-cli", "antigravity", "opencode", "gemini-cli", "grok-build"]) {
      expect(screen.getByTestId(`harness-icon-${id}`)).toHaveAttribute("data-icon", id);
    }
    expect(screen.getByTestId("harness-icon-my-custom")).toHaveAttribute("data-icon", "custom");
  });

  it("badges capability from the probe and falls back to the manifest surface", async () => {
    const fake = fakeHarnesses();
    fake.probe.mockImplementation(async ({ id, target }) => {
      const item = (await fake.list()).harnesses.find((h) => h.id === id)!;
      return probeReport(item, target, {
        capability: id === "claude-code" ? "orchestrator_and_workers" : "workers_only",
      });
    });
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    await waitFor(() =>
      expect(screen.getByTestId("harness-claude-code-surface")).toHaveTextContent(
        "Orchestrator + Workers",
      ),
    );
    await waitFor(() =>
      expect(screen.getByTestId("harness-aider-surface")).toHaveTextContent(/^Workers$/),
    );
    expect(screen.getByTestId("harness-opencode-surface")).toHaveTextContent(/^Workers$/);
  });

  it("keeps each card to one status line and no ToS or documentation copy", async () => {
    const fake = fakeHarnesses();
    render(
      <HarnessesPanel bridge={bridge(fake.surface)} homeConnected homeLabel="Studio VPS" />,
    );
    const claude = await screen.findByTestId("harness-claude-code");
    await waitFor(() =>
      expect(within(claude).getByTestId("harness-claude-code-local")).toHaveTextContent("Ready"),
    );
    expect(within(claude).queryByText(/Consumer Terms/)).toBeNull();
    expect(within(claude).queryByText("Documentation")).toBeNull();
    expect(within(claude).queryByRole("button", { name: /Connect on/ })).toBeNull();
    expect(fake.probe).toHaveBeenCalledWith({ id: "claude-code", target: "local" });
    expect(fake.probe).toHaveBeenCalledWith({ id: "claude-code", target: "home_vps" });
  });

  it("shows OpenCode as Ready with the bundled engine and no connect buttons", async () => {
    const fake = fakeHarnesses();
    fake.probe.mockImplementation(async ({ id, target }) => {
      const item = (await fake.list()).harnesses.find((h) => h.id === id)!;
      return probeReport(
        item,
        target,
        id === "opencode" ? { status: "ready", bundled: true } : {},
      );
    });
    render(<HarnessesPanel bridge={bridge(fake.surface)} homeConnected homeLabel="Syver VPS 8" />);
    const opencode = await screen.findByTestId("harness-opencode");
    await waitFor(() =>
      expect(within(opencode).getByTestId("harness-opencode-local")).toHaveTextContent(
        "Ready · bundled engine",
      ),
    );
    expect(within(opencode).queryByText("Not installed")).toBeNull();
    expect(within(opencode).queryByRole("button", { name: /Connect on|Sign in/ })).toBeNull();
  });

  it("starts a Home VPS sign-in and shows the automatic loopback forward", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses();
    fake.probe.mockImplementation(async ({ id, target }) => {
      const item = (await fake.list()).harnesses.find((h) => h.id === id)!;
      return probeReport(item, target, {
        readiness: "auth_required",
        status: "installed_needs_signin",
      });
    });
    render(
      <HarnessesPanel bridge={bridge(fake.surface)} homeConnected homeLabel="Studio VPS" />,
    );
    const claude = await screen.findByTestId("harness-claude-code");
    expect(
      await within(claude).findByTestId("harness-claude-code-forward"),
    ).toHaveTextContent("127.0.0.1:54545");
    await user.click(within(claude).getByRole("button", { name: "Sign in on Studio VPS" }));
    expect(fake.connectStart).toHaveBeenCalledWith({ id: "claude-code", target: "home_vps" });
    const result = await screen.findByTestId("harness-connect-result");
    expect(result).toHaveTextContent("Temporary loopback forward on 127.0.0.1:54545");
  });

  it("disables Sign in in a non-desktop bridge", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses();
    fake.probe.mockImplementation(async ({ id, target }) => {
      const item = (await fake.list()).harnesses.find((h) => h.id === id)!;
      return probeReport(item, target, { status: "installed_needs_signin", readiness: "auth_required" });
    });
    render(<HarnessesPanel bridge={bridge(fake.surface, "http-sse")} />);
    expect(await screen.findByText("Desktop only")).toBeTruthy();
    await screen.findAllByText("Sign-in needed");
    expect(screen.queryByRole("button", { name: "Sign in" })).toBeNull();
    await user.click(screen.getByTestId("harness-add-custom"));
    expect(screen.getByRole("button", { name: "Add harness" })).toBeDisabled();
  });

  it("shows the install hint and no sign-in button when the binary is missing", async () => {
    const initial = [
      manifest({
        id: "claude-code",
        name: "Claude Code",
        binary: "claude",
        install_cmd: "npm install -g @anthropic-ai/claude-code",
      }),
    ];
    const fake = fakeHarnesses({ initial });
    fake.probe.mockImplementation(async ({ target }) =>
      probeReport(initial[0]!, target, {
        binary: "missing",
        readiness: "install_required",
        auth: "unknown",
      }),
    );
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);

    const card = await screen.findByTestId("harness-claude-code");
    await waitFor(() =>
      expect(within(card).getByTestId("harness-claude-code-install")).toHaveTextContent(
        "npm install -g @anthropic-ai/claude-code",
      ),
    );
    expect(within(card).getByTestId("harness-claude-code-local")).toHaveTextContent("Not installed");
    expect(within(card).queryByRole("button", { name: "Sign in" })).toBeNull();
  });

  it("never sticks on Checking: a hung probe times out with a Retry", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const initial = [manifest({ id: "claude-code", name: "Claude Code", binary: "claude" })];
      const fake = fakeHarnesses({ initial });
      fake.probe.mockImplementation(() => new Promise(() => undefined));
      render(<HarnessesPanel bridge={bridge(fake.surface)} />);
      const card = await screen.findByTestId("harness-claude-code");
      expect(within(card).getByTestId("harness-claude-code-local")).toHaveTextContent("Checking");
      await vi.advanceTimersByTimeAsync(21_000);
      await waitFor(() =>
        expect(within(card).getByTestId("harness-claude-code-local")).toHaveTextContent("Check failed"),
      );
      expect(within(card).getByRole("button", { name: "Retry" })).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("offers a chat-assist add button that opens chat with a setup prompt", async () => {
    const user = userEvent.setup();
    const onOpenChat = vi.fn();
    const fake = fakeHarnesses();
    render(<HarnessesPanel bridge={bridge(fake.surface)} onOpenChat={onOpenChat} />);
    await screen.findByTestId("harness-opencode");
    expect(screen.getByTestId("harness-add-custom")).toBeTruthy();
    await user.click(
      screen.getByRole("button", { name: "Ask Global Orchestrator / Local Chat to help add" }),
    );
    expect(onOpenChat).toHaveBeenCalledTimes(1);
    expect(onOpenChat).toHaveBeenCalledWith(ADD_HARNESS_PROMPT);
    expect(ADD_HARNESS_PROMPT).toMatch(/custom harness manifest/);
  });

  it("hides the chat-assist button when no chat callback is wired", async () => {
    const fake = fakeHarnesses();
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    await screen.findByTestId("harness-opencode");
    expect(screen.queryByTestId("harness-ask-chat")).toBeNull();
  });

  it("saves an owner-defined manifest with builtin false and both auth modes", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses();
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    await screen.findByTestId("harness-opencode");

    await user.click(screen.getByTestId("harness-add-custom"));
    await user.type(screen.getByLabelText("ID"), "my-harness");
    await user.type(screen.getByLabelText("Binary"), "my-harness");
    await user.type(screen.getByLabelText("Name"), "My Harness");
    await user.selectOptions(screen.getByLabelText("Protocol"), "stream-json");
    await user.type(screen.getByLabelText("OAuth callback port"), "1455");
    await user.type(
      screen.getByLabelText("Install command (shown, never run automatically)"),
      "npm install -g my-harness",
    );
    await user.type(
      screen.getByLabelText("Sign-in command (shell-free)"),
      "my-harness login",
    );
    await user.click(screen.getByLabelText("Subscription sign-in"));
    await user.type(
      screen.getByLabelText("API-key versus subscription terms note"),
      "API-key use follows API terms; subscription use follows consumer terms.",
    );
    await user.type(
      screen.getByLabelText("Documentation URL"),
      "https://example.com/docs",
    );
    await user.click(screen.getByRole("button", { name: "Add harness" }));

    await waitFor(() => expect(fake.saveCustom).toHaveBeenCalledTimes(1));
    expect(fake.saveCustom).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "my-harness",
        name: "My Harness",
        binary: "my-harness",
        surface: "orchestrator_and_workers",
        protocol: "stream-json",
        supports_embedded_chat: true,
        auth_modes: ["api_key", "subscription"],
        oauth_callback_port: 1455,
        builtin: false,
      }),
    );
    expect(await screen.findByTestId("harness-my-harness")).toBeTruthy();
  });

  it("maps the custom surface and protocol so the split stays valid", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses();
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);
    await screen.findByTestId("harness-opencode");

    await user.click(screen.getByTestId("harness-add-custom"));
    expect(screen.getByLabelText("Surface")).toHaveValue("orchestrator_and_workers");
    expect(screen.getByLabelText("Protocol")).toHaveValue("acp");

    await user.selectOptions(screen.getByLabelText("Surface"), "workers_only_terminal");
    expect(screen.getByLabelText("Protocol")).toHaveValue("cli-pty");

    await user.selectOptions(screen.getByLabelText("Protocol"), "acp");
    expect(screen.getByLabelText("Surface")).toHaveValue("orchestrator_and_workers");
  });

  it("removes a custom harness only after the inline confirmation", async () => {
    const user = userEvent.setup();
    const custom = manifest({
      id: "mine",
      name: "Mine",
      binary: "mine",
      builtin: false,
      auth_modes: ["api_key"],
    });
    const fake = fakeHarnesses({ initial: [custom] });
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);

    const card = await screen.findByTestId("harness-mine");
    await user.click(within(card).getByRole("button", { name: "Remove" }));
    expect(fake.deleteCustom).not.toHaveBeenCalled();
    await user.click(within(card).getByRole("button", { name: "Confirm remove" }));

    await waitFor(() => expect(fake.deleteCustom).toHaveBeenCalledWith("mine"));
    await waitFor(() => expect(screen.queryByTestId("harness-mine")).toBeNull());
  });

  it("shows a safe probe failure and a registry warning", async () => {
    const fake = fakeHarnesses({
      warnings: ["broken.toml: unknown field 'api_key'"],
      probeError: {
        code: "ssh_auth",
        message: "SSH authentication failed",
        hint: null,
        retryable: false,
      } as unknown as Error,
    });
    render(<HarnessesPanel bridge={bridge(fake.surface)} />);

    expect(
      await screen.findByRole("list", { name: "Harness registry warnings" }),
    ).toHaveTextContent("unknown field 'api_key'");
    const opencode = await screen.findByTestId("harness-opencode");
    await waitFor(() =>
      expect(within(opencode).getByTestId("harness-opencode-local")).toHaveTextContent(
        "Check failed: SSH authentication failed",
      ),
    );
  });

  it("nests provider management inside the default OpenCode card", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses({ initial: [manifest({ id: "opencode" })] });
    const mock = new MockBridge("empty");
    const desktop = {
      ...mock,
      kind: "tauri" as const,
      preview: false,
      harnesses: fake.surface,
    } as unknown as HarnessesBridge;
    render(<HarnessesPanel bridge={desktop} />);

    const opencode = await screen.findByTestId("harness-opencode");
    expect(within(opencode).getByTestId("harness-opencode-providers")).toBeInTheDocument();
    // Only connected providers sit in the card; DeepSeek is not connected yet.
    await within(opencode).findByTestId("harness-opencode-engine-state");
    expect(within(opencode).queryByTestId("opencode-provider-deepseek")).toBeNull();
    expect(within(opencode).queryByRole("searchbox")).toBeNull();

    const add = within(opencode).getByRole("button", { name: "Add provider" });
    await user.click(add);
    const addDialog = await screen.findByRole("dialog", { name: "Add provider" });
    const row = await within(addDialog).findByTestId("opencode-provider-deepseek");
    expect(row).toHaveTextContent("DeepSeek");

    const secret = ["sk", "harnessOnly1234567890"].join("_");
    await user.click(within(row).getByRole("button", { name: "Add key for DeepSeek" }));
    const keyDialog = await screen.findByRole("dialog", { name: "Connect DeepSeek" });
    await user.type(within(keyDialog).getByLabelText("API key for DeepSeek"), secret);
    await user.click(within(keyDialog).getByRole("button", { name: "Save key" }));

    expect(
      await within(opencode).findByTestId("harness-opencode-provider-notice"),
    ).toHaveTextContent(/DeepSeek (connected|key saved)/);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(
      (await within(opencode).findByTestId("opencode-provider-deepseek")).getAttribute("data-state"),
    ).toBe("connected");
    expect(document.body.innerHTML).not.toContain(secret);
    mock.dispose();
  });

  it("layers the add-provider popups: Esc returns to the parent and focus to the trigger", async () => {
    const user = userEvent.setup();
    const fake = fakeHarnesses({ initial: [manifest({ id: "opencode" })] });
    const mock = new MockBridge("empty");
    const desktop = {
      ...mock,
      kind: "tauri" as const,
      preview: false,
      harnesses: fake.surface,
    } as unknown as HarnessesBridge;
    const outerEsc = vi.fn();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") outerEsc();
    };
    document.addEventListener("keydown", onKey);
    render(<HarnessesPanel bridge={desktop} />);

    const opencode = await screen.findByTestId("harness-opencode");
    await within(opencode).findByTestId("harness-opencode-engine-state");
    const add = within(opencode).getByRole("button", { name: "Add provider" });
    await user.click(add);
    const addDialog = await screen.findByRole("dialog", { name: "Add provider" });
    // The search field stands alone above the list, outside the scroll region.
    const search = within(addDialog).getByRole("searchbox", { name: "Search providers" });
    expect(search.closest(".ui-scroll")).toBeNull();
    expect(addDialog.querySelectorAll(".ui-scroll")).toHaveLength(1);
    await user.type(search, "deepseek");
    const connect = await within(addDialog).findByRole("button", { name: "Add key for DeepSeek" });
    await user.click(connect);
    const keyDialog = await screen.findByRole("dialog", { name: "Connect DeepSeek" });
    expect(keyDialog.querySelectorAll(".ui-scroll")).toHaveLength(0);

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Connect DeepSeek" })).toBeNull();
    expect(screen.getByRole("dialog", { name: "Add provider" })).toBeTruthy();
    expect(connect).toHaveFocus();

    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(add).toHaveFocus();
    // Neither Esc reached listeners below the popup layers (the Settings modal's own).
    expect(outerEsc).not.toHaveBeenCalled();
    document.removeEventListener("keydown", onKey);
    mock.dispose();
  });

  it("says honestly when the bridge has no harness surface", async () => {
    render(<HarnessesPanel bridge={bridge(undefined)} />);
    expect(
      screen.getByText(/Harness connect is available in the desktop app/),
    ).toBeTruthy();
  });
});
