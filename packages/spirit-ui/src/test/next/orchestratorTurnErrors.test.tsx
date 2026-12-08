import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import type { ChatModelView, ChatSessionView, SessionId } from "../../bridge/wire";
import { resetConversations, useConversations, type ChatMessageView } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const NEON: ChatModelView = {
  id: "openrouter/google/gemini-4-neon",
  label: "Gemini 4 Neon",
  provider: "openrouter",
  tier: "byok",
};
const FLASH: ChatModelView = {
  id: "deepseek/deepseek-flash",
  label: "DeepSeek Flash",
  provider: "deepseek",
  tier: "included",
};

const bridges: MockBridge[] = [];

type ViewPatch = Partial<ChatSessionView>;

function failedTurn(): ChatMessageView[] {
  return [
    {
      id: "u1",
      role: "user",
      origin: "user",
      text: ["hello"],
      created_at: "2026-12-01T09:00:00.000Z",
    },
    {
      id: "a1",
      role: "assistant",
      origin: "model",
      text: [],
      created_at: "2026-12-01T09:00:01.000Z",
      error: { kind: "provider.quota", model: { provider: "openrouter", id: "google/gemini-4-neon" } },
    },
  ];
}

/** Opens the global orchestrator on a mock whose session view carries the given patch. */
async function openGlobal(patch: ViewPatch) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge("busy");
  const chat = bridge.chat!;
  const withPatch = (view: ChatSessionView): ChatSessionView => ({ ...view, ...patch });
  const start = chat.start.bind(chat);
  chat.start = async (input) => withPatch(await start(input));
  const attach = chat.attach.bind(chat);
  chat.attach = async (session) => withPatch(await attach(session));
  bridges.push(bridge);
  const user = userEvent.setup();
  render(<NextShell bridge={bridge as SpiritBridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByTestId("connect-prompt-connect"));
  await waitFor(() => expect(useFleetStore.getState().connection.state).toBe("connected"));
  await screen.findByRole("heading", { name: "Global orchestrator", level: 1 });
  return { bridge, user };
}

function setTranscript(messages: ChatMessageView[]) {
  act(() => {
    useConversations.setState((state) => ({
      messages: { ...state.messages, global: messages },
    }));
  });
}

const HELD = { writer: { state: "held", can_take_over: false, can_release: true }, access: "owner" } as const;
const READ_ONLY = {
  writer: { state: "available", can_take_over: true, can_release: false },
  access: "read_only",
} as const;

beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("orchestrator turn errors and model seat", () => {
  it("renders a failed turn as an error card naming the provider and model, with the typed reason", async () => {
    await openGlobal({ ...HELD, model: NEON, available_models: [NEON, FLASH] });
    setTranscript(failedTurn());

    const card = await screen.findByTestId("turn-error");
    expect(within(card).getByTestId("turn-error-model")).toHaveTextContent(
      "openrouter · google/gemini-4-neon",
    );
    expect(within(card).getByTestId("turn-error-kind")).toHaveTextContent("provider.quota");
    expect(card).toHaveTextContent("out of credits");
    expect(within(card).getByRole("button", { name: "Switch model" })).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Connect a provider" })).toBeInTheDocument();
    // Never a silent, empty assistant reply.
    expect(screen.getAllByTestId("assistant-message")).toHaveLength(1);
  });

  it("offers the first working free model as a one-click switch and applies it through the bridge", async () => {
    const { bridge, user } = await openGlobal({ ...HELD, model: NEON, available_models: [NEON, FLASH] });
    const setModel = vi.fn(async (session: SessionId) => ({
      ...(await bridge.chat!.attach(session)),
      ...HELD,
      model: FLASH,
      available_models: [NEON, FLASH],
    }));
    bridge.chat!.setModel = setModel;
    setTranscript(failedTurn());

    await user.click(await screen.findByTestId("turn-error-fallback"));
    expect(setModel).toHaveBeenCalledWith("global", FLASH.id);
    await waitFor(() =>
      expect(screen.getByTestId("composer-model")).toHaveAttribute("aria-label", "Model: DeepSeek Flash"),
    );
    // The change shows in history as a model-switched item.
    expect(await screen.findByTestId("model-switched")).toHaveTextContent("deepseek · deepseek-flash");
  });

  it("keeps the model seat display-only without the lease and offers no switch actions", async () => {
    const { bridge } = await openGlobal({ ...READ_ONLY, model: NEON, available_models: [NEON, FLASH] });
    const setModel = vi.spyOn(bridge.chat!, "setModel");
    setTranscript(failedTurn());

    const card = await screen.findByTestId("turn-error");
    expect(within(card).queryByRole("button", { name: "Switch model" })).not.toBeInTheDocument();
    expect(within(card).queryByTestId("turn-error-fallback")).not.toBeInTheDocument();
    expect(setModel).not.toHaveBeenCalled();
  });

  it("shows the session's own model in the seat on first render, never a catalog default", async () => {
    await openGlobal({ ...READ_ONLY, model: NEON, available_models: [NEON, FLASH] });
    expect(await screen.findByTestId("composer-model")).toHaveAttribute(
      "aria-label",
      "Model: Gemini 4 Neon",
    );
  });

  it("reads Orchestrator default when the session reports no model", async () => {
    await openGlobal({ ...READ_ONLY, model: null, available_models: [NEON, FLASH] });
    expect(await screen.findByTestId("composer-model")).toHaveAttribute(
      "aria-label",
      "Model: Orchestrator default",
    );
  });

  it("anchors the transcript to the latest turn and keeps position once the owner scrolls up", async () => {
    await openGlobal({ ...HELD, model: NEON, available_models: [NEON, FLASH] });
    const scrollIntoView = Element.prototype.scrollIntoView as ReturnType<typeof vi.fn>;
    setTranscript(failedTurn());
    await screen.findByTestId("turn-error");
    expect(scrollIntoView).toHaveBeenCalled();

    const scroller = screen.getByRole("group", { name: "Conversation" });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 2000 });
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 500 });
    scroller.scrollTop = 100;
    fireEvent.scroll(scroller);
    scrollIntoView.mockClear();

    setTranscript([
      ...failedTurn(),
      { id: "u2", role: "user", origin: "user", text: ["again"], created_at: "2026-12-01T09:01:00.000Z" },
    ]);
    await screen.findByText("again");
    expect(scrollIntoView).not.toHaveBeenCalled();

    // Back at the bottom, new turns follow again.
    scroller.scrollTop = 1500;
    fireEvent.scroll(scroller);
    setTranscript([
      ...failedTurn(),
      { id: "u2", role: "user", origin: "user", text: ["again"], created_at: "2026-12-01T09:01:00.000Z" },
      { id: "u3", role: "user", origin: "user", text: ["more"], created_at: "2026-12-01T09:02:00.000Z" },
    ]);
    await screen.findByText("more");
    expect(scrollIntoView).toHaveBeenCalled();
  });
});
