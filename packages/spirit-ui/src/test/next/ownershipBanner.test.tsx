import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge, type MockScenario } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: MockBridge[] = [];

async function openGlobal(scenario: MockScenario) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge(scenario);
  bridges.push(bridge);
  const user = userEvent.setup();
  render(<NextShell bridge={bridge as SpiritBridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByTestId("connect-prompt-connect"));
  await waitFor(() =>
    expect(useFleetStore.getState().connection.state).toBe("connected"),
  );
  await screen.findByRole("heading", { name: "Global orchestrator", level: 1 });
  return { user, bridge };
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("session ownership badge (unified Take over)", () => {
  it("shows where an idle session lives with no Take over button of its own", async () => {
    const { bridge } = await openGlobal("owner-idle");
    const banner = await screen.findByTestId("ownership-banner");
    expect(within(banner).getByTestId("ownership-where")).toHaveTextContent(
      "Active on OpenCode · macbook",
    );
    expect(within(banner).getByTestId("ownership-activity")).toHaveTextContent(
      "Idle",
    );
    expect(within(banner).queryByRole("button")).not.toBeInTheDocument();
    expect(bridge.takeovers).toEqual([]);
  });

  it("never takes over through the legacy path or prints the pairing error", async () => {
    const { bridge } = await openGlobal("owner-running");
    const banner = await screen.findByTestId("ownership-banner");
    expect(within(banner).getByTestId("ownership-activity")).toHaveTextContent(
      "Running",
    );
    expect(screen.queryByRole("button", { name: "Take over" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("ownership-error")).not.toBeInTheDocument();
    expect(
      screen.queryByText(/Pair this computer as a local node/),
    ).not.toBeInTheDocument();
    expect(bridge.takeovers).toEqual([]);
  });

  it("shows no banner when StackSpirit already owns the session", async () => {
    await openGlobal("owner-local");
    expect(screen.queryByTestId("ownership-banner")).not.toBeInTheDocument();
  });

  it("shows no banner when the snapshot has no owner", async () => {
    await openGlobal("busy");
    expect(screen.queryByTestId("ownership-banner")).not.toBeInTheDocument();
  });

  it("stays read-only and never fakes ownership when StackSpirit lacks takeover", async () => {
    const { bridge } = await openGlobal("owner-unsupported");
    await screen.findByTestId("ownership-banner");
    expect(screen.queryByRole("button", { name: "Take over" })).not.toBeInTheDocument();
    expect(bridge.takeovers).toEqual([]);
  });
});
