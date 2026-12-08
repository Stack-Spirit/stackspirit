import { act, render, screen, waitFor } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

afterEach(() => {
  resetShellUi();
  resetConversations();
  resetFleetStore();
});

describe("initial loading shell", () => {
  it("shows a calm loading shell before hosts load, then the live shell", async () => {
    resetFleetStore();
    resetConversations();
    render(<NextShell bridge={new MockBridge("busy")} />);
    const loading = screen.getByTestId("loading-shell");
    expect(loading).toHaveAttribute("aria-busy", "true");
    expect(loading).toHaveAttribute("role", "status");
    expect(loading).toHaveTextContent("Starting StackSpirit");
    expect(screen.queryByTestId("next-shell")).not.toBeInTheDocument();

    await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
    await act(async () => undefined);
    expect(screen.queryByTestId("loading-shell")).not.toBeInTheDocument();
    // The cockpit fades in (class), rather than jumping in.
    expect(screen.getByTestId("next-shell")).toHaveClass("nx-boot-enter");
  });
});

describe("startup window config", () => {
  const desktop = resolve(__dirname, "../../../../../apps/spirit-desktop");
  const conf = JSON.parse(readFileSync(resolve(desktop, "src-tauri/tauri.conf.json"), "utf8"));
  const main = conf.app.windows[0];

  it("starts hidden with a Meadow background and a relaxed minimum size", () => {
    expect(main.visible).toBe(false);
    expect(main.backgroundColor).toBe("#F5F7F0");
    expect(main.minWidth).toBeLessThanOrEqual(540);
    expect(main.minHeight).toBeLessThanOrEqual(440);
  });

  it("paints the Meadow colours before the app loads", () => {
    const html = readFileSync(resolve(desktop, "../../packages/spirit-ui/src/next/theme.css"), "utf8").toLowerCase();
    expect(html).toContain("#f5f7f0");
    expect(html).toContain("#0d120f");
  });
});
