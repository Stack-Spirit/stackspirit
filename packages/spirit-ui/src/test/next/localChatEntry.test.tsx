import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import type { HostProfile } from "../../bridge/wire";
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
      sha256: "SHA256:localChatEntry00000000000000000000000000",
      pinned_at: "2026-11-18T09:00:00.000Z",
    },
    created_at: "2026-11-18T09:00:00.000Z",
    updated_at: "2026-11-18T09:00:00.000Z",
    last_connected_at: null,
  };
}

async function renderSaved() {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge({ scenario: "busy", hosts: [savedHost()] });
  bridges.push(bridge);
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  return userEvent.setup();
}

const nav = () => screen.getByRole("navigation", { name: "Sessions" });

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetCloudAccount();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("Local chat entry", () => {
  it("opens the Local chat from the sidebar with its own title", async () => {
    const user = await renderSaved();
    await user.click(within(nav()).getByRole("button", { name: /Local chat/ }));
    expect(await screen.findByRole("heading", { name: "Local chat", level: 1 })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Setup assistant" })).not.toBeInTheDocument();
    expect(within(nav()).getByRole("button", { name: /Local chat/ })).toHaveAttribute("aria-current", "page");
    expect(screen.queryByTestId("saved-server-card")).not.toBeInTheDocument();
  });

  it("keeps the Setup assistant as a separate entry", async () => {
    const user = await renderSaved();
    await user.click(within(nav()).getByRole("button", { name: /Setup assistant/ }));
    expect(await screen.findByRole("heading", { name: "Setup assistant", level: 1 })).toBeInTheDocument();
    expect(within(nav()).getByRole("button", { name: /Local chat/ })).not.toHaveAttribute("aria-current");
  });

  it("does not redirect Local chat when a server connects", async () => {
    const user = await renderSaved();
    await user.click(within(nav()).getByRole("button", { name: /Local chat/ }));
    await screen.findByRole("heading", { name: "Local chat", level: 1 });

    await useFleetStore.getState().connect("host-saved");
    await waitFor(() => expect(useFleetStore.getState().connection.state).toBe("connected"));

    expect(screen.getByRole("heading", { name: "Local chat", level: 1 })).toBeInTheDocument();
    expect(within(nav()).getByRole("button", { name: /Local chat/ })).toHaveAttribute("aria-current", "page");
  });
});
