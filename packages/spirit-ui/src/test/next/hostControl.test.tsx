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

async function openProject(scenario: MockScenario) {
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
  const row = await screen.findByRole("button", { name: /^stackspirit/ });
  await user.click(row);
  const group = row.closest(".nx-proj") as HTMLElement;
  await user.click(within(group).getByRole("button", { name: "Orchestrator" }));
  await screen.findByRole("heading", { name: "stackspirit", level: 1 });
  return { user, bridge };
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("session host control", () => {
  it("moves the project chat to the local node and shows the refreshed host", async () => {
    const { user, bridge } = await openProject("owner-project");
    const host = await screen.findByTestId("orchestrator-host");
    expect(host).toHaveTextContent("Home");

    await user.click(host);
    const panel = await screen.findByRole("group", { name: "Choose session host" });
    expect(within(panel).getByRole("button", { name: "Home (this server)" })).toBeDisabled();
    const local = await within(panel).findByRole("button", { name: "Local · local-mac" });
    await waitFor(() => expect(local).toBeEnabled());
    // Nothing moved just because the menu opened.
    expect(bridge.orchestratorMoves).toEqual([]);

    await user.click(local);
    await waitFor(() =>
      expect(bridge.orchestratorMoves).toEqual([
        { name: "local-chat", target: { kind: "node", node: "local-mac" } },
      ]),
    );
    await waitFor(() =>
      expect(screen.getByTestId("orchestrator-host")).toHaveTextContent("Local · local-mac"),
    );
    expect(screen.getByTestId("orchestrator-host-note")).toHaveTextContent(
      "Moved to local-mac.",
    );
    expect(screen.getByTestId("orchestrator-host-capability")).toHaveTextContent(
      "Local · has your logins",
    );
    expect(screen.queryByRole("group", { name: "Choose session host" })).not.toBeInTheDocument();
  });

  it("moves back Home and reports a typed failure without changing the label", async () => {
    const { user, bridge } = await openProject("owner-project");
    await user.click(await screen.findByTestId("orchestrator-host"));
    const first = await screen.findByRole("group", { name: "Choose session host" });
    await user.click(await within(first).findByRole("button", { name: "Local · local-mac" }));
    await waitFor(() =>
      expect(screen.getByTestId("orchestrator-host")).toHaveTextContent("Local · local-mac"),
    );

    await user.click(screen.getByTestId("orchestrator-host"));
    const panel = await screen.findByRole("group", { name: "Choose session host" });
    await waitFor(() =>
      expect(within(panel).getByRole("button", { name: "Local · local-mac" })).toBeDisabled(),
    );
    await user.click(within(panel).getByRole("button", { name: "Home (this server)" }));
    // Leaving local reach is confirmed first.
    expect(bridge.orchestratorMoves).toHaveLength(1);
    await user.click(await screen.findByRole("button", { name: "Move to Home" }));
    await waitFor(() =>
      expect(screen.getByTestId("orchestrator-host")).toHaveTextContent("Home"),
    );
    expect(screen.getByTestId("orchestrator-host-capability")).toHaveTextContent(
      "Home · keeps running",
    );
    expect(bridge.orchestratorMoves.at(-1)).toEqual({
      name: "local-chat",
      target: { kind: "home" },
    });

    bridge.localOrchestrators!.orchestratorMove = async () => {
      throw { code: "gate", message: "not_supported", retryable: false };
    };
    await user.click(screen.getByTestId("orchestrator-host"));
    await user.click(
      await screen.findByRole("button", { name: "Local · local-mac" }),
    );
    expect(await screen.findByTestId("orchestrator-host-error")).toHaveTextContent(
      "This StackSpirit cannot move orchestrators",
    );
    expect(screen.getByTestId("orchestrator-host")).toHaveTextContent("Home");
  });

  it("closes the panel with Escape", async () => {
    const { user } = await openProject("owner-project");
    await user.click(await screen.findByTestId("orchestrator-host"));
    await screen.findByRole("group", { name: "Choose session host" });
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: "Choose session host" })).not.toBeInTheDocument();
  });

  it("renders no host control without a project orchestrator card", async () => {
    resetFleetStore();
    resetConversations();
    const bridge = new MockBridge("busy");
    bridges.push(bridge);
    const user = userEvent.setup();
    render(<NextShell bridge={bridge as SpiritBridge} />);
    await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
    await user.click(screen.getByTestId("connect-prompt-connect"));
    await screen.findByRole("heading", { name: "Global orchestrator", level: 1 });
    expect(screen.queryByTestId("orchestrator-host")).not.toBeInTheDocument();
  });

  it("parks on Home only after an explicit confirmation that warns about lost local access", async () => {
    const { user, bridge } = await openProject("owner-project");
    expect(screen.queryByTestId("orchestrator-park")).not.toBeInTheDocument();
    await user.click(await screen.findByTestId("orchestrator-host"));
    await user.click(await screen.findByRole("button", { name: "Local · local-mac" }));
    await waitFor(() =>
      expect(screen.getByTestId("orchestrator-host-capability")).toHaveTextContent(
        "Local · has your logins",
      ),
    );

    await user.click(screen.getByTestId("orchestrator-park"));
    const dialog = await screen.findByTestId("writer-dialog");
    expect(dialog).toHaveTextContent("loses your local logins, files and tools");
    // Nothing moves until the owner confirms.
    expect(bridge.orchestratorMoves).toHaveLength(1);
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(bridge.orchestratorMoves).toHaveLength(1);

    await user.click(screen.getByTestId("orchestrator-park"));
    await user.click(await screen.findByRole("button", { name: "Move to Home" }));
    await waitFor(() => expect(bridge.orchestratorMoves).toHaveLength(2));
    expect(bridge.orchestratorMoves[1]?.target).toEqual({ kind: "home" });
    await waitFor(() =>
      expect(screen.getByTestId("orchestrator-host-capability")).toHaveTextContent(
        "Home · keeps running",
      ),
    );
    expect(screen.queryByTestId("orchestrator-park")).not.toBeInTheDocument();
    // The chat reconnected on its own: no manual Reconnect button.
    expect(screen.getByTestId("orchestrator-host-note")).toHaveTextContent("reconnected");
    expect(screen.queryByRole("button", { name: "Reconnect" })).not.toBeInTheDocument();
  });

  function injectOwner(kind: string) {
    const fleet = useFleetStore.getState().fleet!;
    const orchestrator = fleet.orchestrators.find((row) => row.name === "local-chat")!;
    useFleetStore.setState({
      fleet: {
        ...fleet,
        session_owners: [
          {
            session_id: orchestrator.session_id,
            surface_id: null,
            label: "Other surface",
            holder: "someone",
            kind,
            node: "other",
            activity: "running",
            mode: "interactive",
            state: "active",
            epoch: 1,
            acquired_at: "2026-11-28T09:00:00Z",
            heartbeat_at: "2026-11-28T09:00:01Z",
            expires_at: "2026-11-28T09:05:00Z",
          },
        ],
      },
    });
  }

  it("needs two confirmations to take over a running stoppable surface", async () => {
    const { user, bridge } = await openProject("owner-project");
    injectOwner("desktop");
    await user.click(await screen.findByTestId("orchestrator-host"));
    await user.click(await screen.findByRole("button", { name: "Local · local-mac" }));
    expect(await screen.findByTestId("host-holder-stoppable")).toBeInTheDocument();
    expect(bridge.orchestratorMoves).toEqual([]);
    await user.click(screen.getByRole("button", { name: "Continue" }));
    expect(await screen.findByTestId("host-stop-confirm")).toBeInTheDocument();
    expect(bridge.orchestratorMoves).toEqual([]);
    await user.click(screen.getByRole("button", { name: "Move" }));
    await waitFor(() => expect(bridge.orchestratorMoves).toHaveLength(1));
  });

  it("explains an external running surface cannot be stopped remotely and does not move", async () => {
    const { user, bridge } = await openProject("owner-project");
    injectOwner("claude_desktop");
    await user.click(await screen.findByTestId("orchestrator-host"));
    await user.click(await screen.findByRole("button", { name: "Local · local-mac" }));
    expect(await screen.findByTestId("host-holder-external")).toHaveTextContent(
      "cannot stop remotely",
    );
    expect(screen.getByRole("button", { name: "Move" })).toBeDisabled();
    expect(bridge.orchestratorMoves).toEqual([]);
  });
});
