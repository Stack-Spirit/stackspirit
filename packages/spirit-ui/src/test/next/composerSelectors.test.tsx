import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import type { ChatModelView, ChatSessionView } from "../../bridge/wire";
import { resetCloudAccount } from "../../cloud/store";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: SpiritBridge[] = [];

const FREE: ChatModelView = {
  id: "opencode/big-pickle",
  label: "Big Pickle",
  provider: "opencode",
  tier: "included",
  variants: ["low", "high"],
};
const BYOK: ChatModelView = {
  id: "anthropic/claude",
  label: "Claude",
  provider: "anthropic",
  tier: "byok",
};

/** Gives the non-setup sessions the verified catalog and the orchestrator's harness. */
function decorate(
  bridge: MockBridge,
  extra: (view: ChatSessionView) => Partial<ChatSessionView>,
) {
  const chat = bridge.chat!;
  const wrap = <T extends (...args: never[]) => Promise<ChatSessionView>>(fn: T) =>
    (async (...args: never[]) => {
      const view = await fn(...args);
      return view.session === "setup" ? view : { ...view, ...extra(view) };
    }) as T;
  chat.start = wrap(chat.start.bind(chat));
  chat.attach = wrap(chat.attach.bind(chat));
}

async function openGlobal(mutate: (bridge: MockBridge) => void) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge("busy");
  mutate(bridge);
  bridges.push(bridge);
  const user = userEvent.setup();
  render(<NextShell bridge={bridge as SpiritBridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByTestId("connect-prompt-connect"));
  await screen.findByRole("heading", { name: "Global orchestrator", level: 1 });
  return { user, bridge };
}

async function openSession(
  entry: RegExp,
  mutate?: (bridge: MockBridge) => void,
) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge({ scenario: "busy" });
  mutate?.(bridge);
  bridges.push(bridge);
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  const user = userEvent.setup();
  const nav = screen.getByRole("navigation", { name: "Sessions" });
  await user.click(within(nav).getByRole("button", { name: entry }));
  await screen.findByTestId("session-location");
  return { user, bridge };
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetCloudAccount();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

async function openSeat(user: ReturnType<typeof userEvent.setup>) {
  await waitFor(() => expect(screen.getByTestId("composer-model")).toBeEnabled());
  await user.click(screen.getByTestId("composer-model"));
  return screen.getByTestId("model-picker-popover");
}

describe("Harness | Model | Reasoning seat", () => {
  it.each([
    ["setup chat", /Setup assistant/],
    ["Local chat", /Local chat/],
  ])("shows one seat with Harness and Model rows on the %s, defaulting to OpenCode", async (_n, entry) => {
    const { user } = await openSession(entry);
    expect(screen.queryByTestId("composer-harness")).not.toBeInTheDocument();
    const popover = await openSeat(user);
    expect(within(popover).getByTestId("composer-row-harness")).toHaveTextContent("OpenCode");
    expect(within(popover).getByTestId("composer-row-harness")).toHaveAccessibleName(
      "Harness: OpenCode",
    );
    // Only the setup chat has an engine catalog; Local reports no list (inert Model row).
    expect(within(popover).getByTestId("composer-row-model")).toHaveTextContent(
      _n === "setup chat" ? /Model.*OpenCode free ·/ : /Model/,
    );
    expect(screen.queryByRole("combobox", { name: "Effort" })).not.toBeInTheDocument();
  });

  it("opens an orchestrator on its endpoint harness and the free model, locked by ASIF", async () => {
    const { user } = await openGlobal((bridge) =>
      decorate(bridge, () => ({
        harness: "opencode",
        model: FREE,
        available_models: [BYOK, FREE],
      })),
    );
    const seat = await screen.findByTestId("composer-model");
    expect(seat).toHaveTextContent("Big Pickle High");
    const popover = await openSeat(user);
    const row = within(popover).getByTestId("composer-row-harness");
    expect(row).toHaveAttribute("aria-disabled", "true");
    expect(within(popover).getByTestId("composer-harness-reason")).toHaveTextContent(/ASIF/);
    await user.click(row);
    expect(screen.getByTestId("model-picker-popover")).toHaveAttribute("data-view", "root");
    expect(within(popover).getByTestId("composer-row-reasoning")).toHaveTextContent("High");
    expect(screen.queryByText("Orchestrator default")).not.toBeInTheDocument();
    expect(screen.queryByTestId("composer-setup-model")).not.toBeInTheDocument();
  });

  it("shows the reported model display-only for an orchestrator, with no model picker", async () => {
    const { user } = await openGlobal((bridge) =>
      decorate(bridge, () => ({
        harness: "opencode",
        model: FREE,
        available_models: [BYOK, FREE],
      })),
    );
    expect(await screen.findByTestId("composer-model")).toHaveTextContent("Big Pickle");
    const popover = await openSeat(user);
    expect(within(popover).queryByRole("listbox")).not.toBeInTheDocument();
    expect(screen.queryByTestId("composer-model-search")).not.toBeInTheDocument();
  });

  it("hides the Reasoning row when the model declares no efforts", async () => {
    const { user } = await openGlobal((bridge) =>
      decorate(bridge, () => ({
        harness: "opencode",
        model: BYOK,
        available_models: [BYOK, FREE],
      })),
    );
    const popover = await openSeat(user);
    expect(within(popover).queryByTestId("composer-row-reasoning")).not.toBeInTheDocument();
    expect(screen.getByTestId("composer-model")).toHaveTextContent(/^Claude$/);
  });

  it("keeps the Set up a model link only when the engine reports zero models", async () => {
    await openGlobal((bridge) =>
      decorate(bridge, () => ({ harness: "opencode", model: null, available_models: [] })),
    );
    expect(await screen.findByTestId("composer-setup-model")).toBeInTheDocument();
  });

  it("navigates the rows with the arrow keys and returns focus to the seat on Escape", async () => {
    const { user } = await openSession(/Local chat/);
    await waitFor(() => expect(screen.getByTestId("composer-model")).toBeEnabled());
    await user.click(screen.getByTestId("composer-model"));
    const harness = await screen.findByTestId("composer-row-harness");
    await waitFor(() => expect(harness).toHaveFocus());
    await user.keyboard("{ArrowDown}");
    expect(screen.getByTestId("composer-row-model")).toHaveFocus();
    await user.keyboard("{ArrowUp}");
    expect(harness).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByTestId("model-picker-popover")).not.toBeInTheDocument();
    expect(screen.getByTestId("composer-model")).toHaveFocus();
  });

  it("sets the default harness for new chats from the Local chat Harness row", async () => {
    const save = vi.fn(async (id: string) => ({
      default_harness_id: id,
      gate: { state: "ready", harness_id: id, protocol: "acp" },
    }));
    const { user } = await openSession(/Local chat/, (bridge) => {
      const chat = bridge.chat as never as Record<string, unknown>;
      chat.harnessSettings = async () => ({
        default_harness_id: "goose",
        gate: { state: "ready", harness_id: "goose", protocol: "acp" },
      });
      chat.setDefaultHarness = save;
    });
    await waitFor(async () => {
      await waitFor(() => expect(screen.getByTestId("composer-model")).toBeEnabled());
      await user.click(screen.getByTestId("composer-model"));
      await user.click(await screen.findByTestId("composer-row-harness"));
      expect(screen.getByTestId("harness-goose")).toBeInTheDocument();
    });
    await user.click(screen.getByTestId("harness-goose"));
    expect(save).toHaveBeenCalledWith("goose");
  });
});
