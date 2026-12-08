import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import type { ChatHarnessView, HostProfile } from "../../bridge/wire";
import { resetCloudAccount } from "../../cloud/store";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: SpiritBridge[] = [];

function savedHost(): HostProfile {
  return {
    id: "host-saved",
    label: "staging-vps",
    ssh: { user: "owner", host: "203.0.113.10", port: 22 },
    identity_file: null,
    stackspirit_home: null,
    default_project: null,
    host_key: {
      algorithm: "ssh-ed25519",
      sha256: "SHA256:chatHarnessChip0000000000000000000000000",
      pinned_at: "2026-11-18T09:00:00.000Z",
    },
    created_at: "2026-11-18T09:00:00.000Z",
    updated_at: "2026-11-18T09:00:00.000Z",
    last_connected_at: null,
  };
}

type Override = (session: string) => Promise<ChatHarnessView | null>;

async function open(entry: RegExp, mutate?: (bridge: MockBridge) => void) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge({ scenario: "busy", hosts: [savedHost()] });
  mutate?.(bridge);
  bridges.push(bridge);
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  const user = userEvent.setup();
  const nav = screen.getByRole("navigation", { name: "Sessions" });
  await user.click(within(nav).getByRole("button", { name: entry }));
  await screen.findByTestId("session-location");
}

function setCapture(bridge: MockBridge, read: Override | undefined) {
  (bridge.chat as { harnessCapture?: Override }).harnessCapture = read;
}

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetCloudAccount();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("Local chat harness chip", () => {
  it("shows the captured harness on Local with an honest tooltip", async () => {
    await open(/Local chat/);
    const chip = await screen.findByTestId("session-harness");
    expect(chip).toHaveTextContent("Harness · OpenCode");
    expect(chip.getAttribute("title")).toBe(
      "This conversation is bound to OpenCode. Changing the default affects new Local chats only.",
    );
  });

  it("shows the safe id for a Goose capture", async () => {
    await open(/Local chat/, (bridge) =>
      setCapture(bridge, async () => ({
        harness_id: "goose",
        protocol: "acp",
      })),
    );
    expect(await screen.findByTestId("session-harness")).toHaveTextContent(
      "Harness · goose",
    );
  });

  it("shows no harness chip on Setup", async () => {
    await open(/Setup assistant/);
    expect(screen.queryByTestId("session-harness")).not.toBeInTheDocument();
  });

  it("shows no chip when the bridge lacks the method", async () => {
    await open(/Local chat/, (bridge) => setCapture(bridge, undefined));
    expect(
      screen.getByRole("heading", { name: "Local chat", level: 1 }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("session-harness")).not.toBeInTheDocument();
  });

  it("keeps the chat working when the capture read fails", async () => {
    await open(/Local chat/, (bridge) =>
      setCapture(bridge, async () => {
        throw new Error("boom");
      }),
    );
    expect(
      screen.getByRole("heading", { name: "Local chat", level: 1 }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("session-location")).toBeInTheDocument();
    expect(screen.queryByTestId("session-harness")).not.toBeInTheDocument();
  });
});
