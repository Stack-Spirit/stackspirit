import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import { resetCloudAccount } from "../../cloud/store";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: SpiritBridge[] = [];

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetCloudAccount();
  resetConversations();
  resetShellUi();
  resetFleetStore();
  delete (navigator as unknown as { clipboard?: Clipboard }).clipboard;
  delete document.documentElement.dataset.ui;
  delete document.documentElement.dataset.theme;
});

async function chooseSettingsMenu(
  user: ReturnType<typeof userEvent.setup>,
  name: string | RegExp,
) {
  await user.click(screen.getByTestId("settings-trigger"));
  await user.click(await screen.findByRole("menuitem", { name }));
}

async function renderShell() {
  resetFleetStore();
  resetConversations();
  resetShellUi();
  resetCloudAccount();
  const bridge = new MockBridge("busy");
  bridges.push(bridge);
  render(<NextShell bridge={bridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  return bridge;
}

describe("Settings modal shell", () => {
  it("opens from the sidebar with a blurred backdrop, a focus trap and Esc/close", async () => {
    const user = userEvent.setup();
    await renderShell();
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();

    await chooseSettingsMenu(user, "Settings");
    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(dialog).toHaveClass("nx-settings-modal");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(screen.getByTestId("settings-backdrop")).toBeInTheDocument();
    expect(screen.getByTestId("settings-view")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "General" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByTestId("settings-pane-general")).toHaveTextContent("Theme");
    expect(dialog.contains(document.activeElement)).toBe(true);

    // Tab is trapped: many tabs later focus is still inside the dialog, never the page.
    for (let index = 0; index < 30; index += 1) await user.tab();
    expect(dialog.contains(document.activeElement)).toBe(true);

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument(),
    );

    await chooseSettingsMenu(user, "Settings");
    await user.click(await screen.findByTestId("settings-close"));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument(),
    );
  });

  it("switches every left-rail category, including Account and the account shortcut", async () => {
    const user = userEvent.setup();
    await renderShell();
    await chooseSettingsMenu(user, "Settings");
    const dialog = await screen.findByRole("dialog", { name: "Settings" });

    await user.click(within(dialog).getByRole("tab", { name: "Account" }));
    expect(within(dialog).getByTestId("settings-pane-account")).toHaveTextContent(
      "StackSpirit Account",
    );
    expect(within(dialog).getByTestId("settings-pane-account")).toHaveTextContent(
      "Managed Homes (EUR & USD)",
    );

    await user.click(within(dialog).getByRole("tab", { name: "Server & Machines" }));
    const server = within(dialog).getByTestId("settings-pane-server");
    expect(server).toHaveTextContent("Home server");
    expect(server).toHaveTextContent("Always-On Machines");
    expect(server).toHaveTextContent("Off-site encrypted backups");

    await user.click(within(dialog).getByRole("tab", { name: "Harnesses" }));
    expect(await within(dialog).findByTestId("harnesses-panel")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("tab", { name: "Your CLIs" }));
    expect(within(dialog).getByTestId("settings-clis-panel")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("tab", { name: "Connect to StackSpirit" }));
    expect(within(dialog).getByTestId("settings-connect-panel")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("tab", { name: "General" }));
    expect(within(dialog).getByRole("group", { name: "Theme" })).toBeInTheDocument();

    // Arrow keys move the tab selection and focus, like a vertical tablist.
    const general = within(dialog).getByRole("tab", { name: "General" });
    general.focus();
    await user.keyboard("{ArrowDown}");
    expect(within(dialog).getByRole("tab", { name: "Account" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(document.activeElement).toBe(
      within(dialog).getByRole("tab", { name: "Account" }),
    );

    await user.keyboard("{Escape}");
    await chooseSettingsMenu(user, /Sign in|Account/);
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Account" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });
});
