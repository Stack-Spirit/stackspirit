import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import type { SpiritBridge } from "../../bridge/SpiritBridge";
import { MockBridge } from "../../bridge/MockBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: SpiritBridge[] = [];

async function openCard() {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge({ scenario: "chat-permission", hosts: [] });
  bridges.push(bridge);
  const user = userEvent.setup();
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByRole("button", { name: /Set up with AI/ }));
  await user.type(await screen.findByRole("textbox", { name: "Message" }), "go{Enter}");
  const card = await screen.findByTestId("permission-card");
  return { user, bridge, card };
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("permission card keyboard safety", () => {
  it("focuses Reject initially, never an allow control", async () => {
    const { card } = await openCard();
    const reject = within(card).getByRole("button", { name: "Reject" });
    await waitFor(() => expect(reject).toHaveFocus());
    expect(within(card).getByRole("button", { name: "Allow once" })).not.toHaveFocus();
    expect(within(card).getByRole("button", { name: "Always allow" })).not.toHaveFocus();
    expect(card).not.toHaveAttribute("tabindex");
  });

  it("Enter and Space on the card body do nothing", async () => {
    const { user, bridge, card } = await openCard();
    const body = within(card).getByRole("heading", { name: "Permission needed" });
    body.setAttribute("tabindex", "-1");
    body.focus();
    await user.keyboard("{Enter}");
    await user.keyboard(" ");
    expect(screen.getByTestId("permission-card")).toBeInTheDocument();
    expect(bridge.permissionAnswers).toEqual([]);
  });

  it("Enter and Space in the composer do nothing to the card", async () => {
    const { user, bridge } = await openCard();
    const composer = screen.getByRole("textbox", { name: "Message" });
    await user.click(composer);
    await user.keyboard("{Enter}");
    await user.keyboard(" ");
    expect(screen.getByTestId("permission-card")).toBeInTheDocument();
    expect(bridge.permissionAnswers).toEqual([]);
  });

  it.each([
    ["Allow once", "once"],
    ["Always allow", "always"],
    ["Reject", "reject"],
  ])("%s calls the reply exactly once", async (name, decision) => {
    const { user, bridge, card } = await openCard();
    await user.click(within(card).getByRole("button", { name }));
    await waitFor(() => expect(screen.queryByTestId("permission-card")).not.toBeInTheDocument());
    expect(bridge.permissionAnswers).toEqual([{ id: "per_preview_1", decision }]);
  });

  it("Escape rejects", async () => {
    const { user, bridge } = await openCard();
    await waitFor(() => expect(screen.getByRole("button", { name: "Reject" })).toHaveFocus());
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByTestId("permission-card")).not.toBeInTheDocument());
    expect(bridge.permissionAnswers).toEqual([{ id: "per_preview_1", decision: "reject" }]);
  });
});
