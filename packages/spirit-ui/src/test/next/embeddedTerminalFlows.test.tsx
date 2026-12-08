import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

// jsdom has no canvas/layout, so xterm.js is replaced by a recording fake.
const terms = vi.hoisted(() => [] as FakeTerm[]);
interface FakeTerm {
  written: string[];
  disposed: boolean;
  cols: number;
  rows: number;
  options: Record<string, unknown>;
  dataHandlers: ((text: string) => void)[];
  resizeHandlers: ((size: { cols: number; rows: number }) => void)[];
}
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    written: string[] = [];
    dataHandlers: ((text: string) => void)[] = [];
    resizeHandlers: ((size: { cols: number; rows: number }) => void)[] = [];
    disposed = false;
    cols = 100;
    rows = 30;
    constructor(public options: Record<string, unknown>) {
      terms.push(this as unknown as FakeTerm);
    }
    loadAddon() {}
    open() {}
    write(data: string | Uint8Array) {
      this.written.push(typeof data === "string" ? data : new TextDecoder().decode(data));
    }
    attachCustomKeyEventHandler() {}
    onData(handler: (text: string) => void) {
      this.dataHandlers.push(handler);
      return { dispose() {} };
    }
    onResize(handler: (size: { cols: number; rows: number }) => void) {
      this.resizeHandlers.push(handler);
      return { dispose() {} };
    }
    hasSelection() {
      return false;
    }
    getSelection() {
      return "";
    }
    paste() {}
    dispose() {
      this.disposed = true;
    }
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/addon-web-links", () => ({ WebLinksAddon: class {} }));
vi.mock("@xterm/addon-webgl", () => ({
  WebglAddon: class {
    constructor() {
      throw new Error("no webgl in jsdom");
    }
  },
}));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi, useShellUi } from "../../next/shellUi";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: MockBridge[] = [];

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  terms.length = 0;
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

async function openSession(finished = false) {
  resetFleetStore();
  resetConversations();
  const bridge = new MockBridge("fresh");
  bridges.push(bridge);
  const user = userEvent.setup();
  render(<NextShell bridge={bridge as SpiritBridge} />);
  await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
  await user.click(screen.getByTestId("connect-prompt-connect"));
  await waitFor(() => expect(useFleetStore.getState().connection.state).toBe("connected"));
  const worker = useFleetStore.getState().fleet?.running.find((card) => card.session_id);
  expect(worker).toBeTruthy();
  if (finished) bridge.finishedTerminalSessions.add(worker!.session_id!);
  act(() => {
    useShellUi.getState().openPanel({ kind: "job", project: worker!.project, jobId: worker!.job_id });
  });
  const panel = await screen.findByTestId("details-panel");
  await user.click(await within(panel).findByRole("button", { name: "Open session" }));
  return { user, bridge, worker: worker! };
}


describe("Embedded terminal flows (ss-231)", () => {
  it("renders the terminal as the whole pane: header bar plus a flexing xterm, no event list", async () => {
    await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    expect(view).toHaveClass("nx-wt");
    // CSS lives in theme.css (no runtime style elements; packaged Tauri CSP would drop them).
    expect(document.querySelectorAll("style")).toHaveLength(0);
    const css = readFileSync(join(__dirname, "..", "..", "next", "theme.css"), "utf8");
    expect(css).toMatch(/\.nx-wt \{[^}]*flex-direction: column[^}]*height: 100%/);
    expect(css).toMatch(/\.nx-wt__pane \{[^}]*flex: 1 1 auto[^}]*min-height: 0/);
    expect(within(view).getByTestId("terminal-screen")).toBeInTheDocument();
    expect(terms).toHaveLength(1);
    expect(screen.queryByTestId("session-events")).not.toBeInTheDocument();
    expect(screen.queryByTestId("worker-session")).not.toBeInTheDocument();
  });

  it("never forwards typing while read-only, and forwards resizes", async () => {
    const { bridge } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    const entry = bridge.terminalLog[0]!;
    act(() => terms[0]!.dataHandlers.forEach((handler) => handler("typed")));
    expect(entry.writes).toEqual([]);
    act(() => terms[0]!.resizeHandlers.forEach((handler) => handler({ cols: 132, rows: 41 })));
    await waitFor(() => expect([entry.cols, entry.rows]).toEqual([132, 41]));
  });

  it("Take over in terminal makes the same pane interactive and keystrokes reach the PTY", async () => {
    const { user, bridge, worker } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    expect(within(view).getByTestId("terminal-takeover")).toHaveTextContent("Take over in terminal");
    await user.click(within(view).getByTestId("terminal-takeover"));
    await within(view).findByText("Interactive · You have control");
    expect(bridge.terminalHandoffs).toEqual([{ sessionId: worker.session_id, action: "take_over" }]);
    const entry = bridge.terminalLog.at(-1)!;
    expect(entry.mode).toBe("interactive");
    expect(bridge.terminalLog[0]!.closed).toBe(true);
    act(() => terms.at(-1)!.dataHandlers.forEach((handler) => handler("ls\r")));
    await waitFor(() => expect(entry.writes).toEqual(["ls\r"]));
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent("Slot #3");
    expect(within(view).getByTestId("terminal-release")).toHaveTextContent("Release");
  });

  it("Resume in terminal overflows to N+1 when every slot is busy, and Release returns to a replay", async () => {
    const { user, bridge } = await openSession(true);
    bridge.terminalSlotsFull = true;
    const view = await screen.findByTestId("worker-terminal");
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished"));
    expect(within(view).queryByTestId("terminal-slot")).not.toHaveTextContent("Overflow");
    expect(within(view).getByTestId("terminal-resume")).toHaveTextContent("Resume in terminal");
    await user.click(within(view).getByTestId("terminal-resume"));
    await within(view).findByText("Interactive · You have control");
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent("Overflow #5");
    expect(within(view).queryByText(/Slot #/)).not.toBeInTheDocument();
    expect(bridge.terminalLog.at(-1)?.mode).toBe("interactive");

    await user.click(within(view).getByTestId("terminal-release"));
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished"));
    expect(bridge.terminalHandoffs.map((entry) => entry.action)).toEqual(["resume", "release"]);
    expect(within(view).queryByTestId("terminal-release")).not.toBeInTheDocument();
    expect(within(view).getByTestId("terminal-resume")).toBeEnabled();
  });

  it("replays a finished session in the terminal itself, not as stacked ASIF events", async () => {
    const { bridge } = await openSession(true);
    const view = await screen.findByTestId("worker-terminal");
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished"));
    expect(bridge.terminalLog).toHaveLength(0);
    const written = terms[0]!.written.join("");
    expect(written).toContain("Session transcript");
    expect(written).toContain("\r\n");
    expect(within(view).queryByTestId("session-events")).not.toBeInTheDocument();
    expect(view.querySelectorAll("[data-testid^='session-event']")).toHaveLength(0);
    expect(within(view).queryByTestId("terminal-takeover")).not.toBeInTheDocument();
    expect(within(view).queryByTestId("terminal-release")).not.toBeInTheDocument();
  });

  it("renders the slot badge for a live worker and the executor badge next to it", async () => {
    await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent(/^Slot #\d+$/);
    expect(within(view).getByTestId("terminal-badge")).toBeInTheDocument();
    expect(within(view).queryByText(/Overflow/)).not.toBeInTheDocument();
  });
});
