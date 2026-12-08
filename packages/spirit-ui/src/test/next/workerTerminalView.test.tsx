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
}
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    written: string[] = [];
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
    onData() {
      return { dispose() {} };
    }
    onResize() {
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
import { transcriptLine } from "../../next/WorkerTerminalView";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";
import { decodeBase64, encodeBase64 } from "../../bridge/base64";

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

describe("base64 and transcript helpers", () => {
  it("round-trips raw bytes", () => {
    const bytes = Uint8Array.from([0, 1, 27, 91, 255, 128]);
    expect(Array.from(decodeBase64(encodeBase64(bytes)))).toEqual(Array.from(bytes));
  });

  it("renders a transcript event as terminal text without control characters", () => {
    const line = transcriptLine({
      seq: 1,
      at: "2026-11-30T10:11:12Z",
      kind: "error",
      actor: "worker",
      summary: "boom\u001b[2J",
      detail: "line one\nline two",
    });
    expect(line).toContain("10:11:12");
    expect(line).toContain("boom[2J");
    expect(line).not.toContain("\u001b[2J");
    expect(line.endsWith("\r\n")).toBe(true);
    expect(line).toContain("line two");
  });
});

describe("Open session embedded terminal", () => {
  it("streams the live PTY into a full-height xterm, read-only", async () => {
    const { bridge, worker } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Live · Read-only"));
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent("Slot #3");
    expect(within(view).getByTestId("terminal-badge").textContent).toMatch(/·/);
    // The old stacked event list is gone.
    expect(screen.queryByTestId("worker-session")).not.toBeInTheDocument();
    expect(screen.queryByTestId("session-events")).not.toBeInTheDocument();

    expect(bridge.terminalLog).toHaveLength(1);
    expect(bridge.terminalLog[0]).toMatchObject({ sessionId: worker.session_id, mode: "read_only", cols: 100, rows: 30 });
    await waitFor(() => expect(terms[0]?.written.join("")).toContain("Claude Code"));

    // Output that arrives after open is written as raw bytes.
    act(() => bridge.emitTerminalData(bridge.terminalLog[0]!.terminalId, "later\r\n"));
    expect(terms[0]?.written.join("")).toContain("later");

    // The host refuses writes to a read-only terminal.
    await expect(bridge.terminal.write(bridge.terminalLog[0]!.terminalId, new Uint8Array([97]))).rejects.toMatchObject({
      code: "refused",
    });

    act(() => bridge.emitTerminalExit(bridge.terminalLog[0]!.terminalId, 0));
    expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished");
  });

  it("copies the SSH attach command", async () => {
    const { user, worker } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await user.click(within(view).getByTestId("terminal-copy-ssh"));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    expect(writeText.mock.calls[0]?.[0]).toContain(`stackspirit terminal attach ${worker.session_id} --readonly`);
  });

  it("closes the PTY when leaving the view", async () => {
    const { user, bridge } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    await user.click(within(view).getByTestId("terminal-back"));
    await waitFor(() => expect(bridge.terminalLog[0]?.closed).toBe(true));
    expect(terms[0]?.disposed).toBe(true);
  });

  it("replays a finished session as a terminal transcript with a resume hook", async () => {
    const { bridge } = await openSession(true);
    const view = await screen.findByTestId("worker-terminal");
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished"));
    expect(bridge.terminalLog).toHaveLength(0);
    expect(terms[0]?.written.join("")).toContain("Session transcript");
    expect(within(view).queryByTestId("session-events")).not.toBeInTheDocument();
    expect(within(view).getByTestId("terminal-resume")).toBeEnabled();
    expect(within(view).queryByTestId("terminal-takeover")).not.toBeInTheDocument();
  });

  it("takes over a live worker, goes interactive and releases back to a finished replay", async () => {
    const { user, bridge, worker } = await openSession();
    const view = await screen.findByTestId("worker-terminal");
    await within(view).findByText("Live · Read-only");
    expect(within(view).queryByTestId("terminal-release")).not.toBeInTheDocument();
    await user.click(within(view).getByTestId("terminal-takeover"));
    await within(view).findByText("Interactive · You have control");
    expect(bridge.terminalHandoffs).toEqual([{ sessionId: worker.session_id, action: "take_over" }]);
    expect(bridge.terminalLog.at(-1)?.mode).toBe("interactive");
    expect(within(view).queryByTestId("terminal-takeover")).not.toBeInTheDocument();
    await user.click(within(view).getByTestId("terminal-release"));
    await waitFor(() => expect(within(view).getByTestId("terminal-status")).toHaveTextContent("Finished"));
    expect(bridge.terminalHandoffs.map((entry) => entry.action)).toEqual(["take_over", "release"]);
    expect(within(view).getByTestId("terminal-resume")).toBeEnabled();
  });

  it("resumes a finished session in an idle slot", async () => {
    const { user, bridge } = await openSession(true);
    const view = await screen.findByTestId("worker-terminal");
    await user.click(await within(view).findByTestId("terminal-resume"));
    await within(view).findByText("Interactive · You have control");
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent("Slot #3");
    expect(bridge.terminalHandoffs.map((entry) => entry.action)).toEqual(["resume"]);
  });

  it("shows an Overflow pill when every slot is busy", async () => {
    const { user, bridge } = await openSession(true);
    bridge.terminalSlotsFull = true;
    const view = await screen.findByTestId("worker-terminal");
    await user.click(await within(view).findByTestId("terminal-resume"));
    await within(view).findByText("Interactive · You have control");
    expect(within(view).getByTestId("terminal-slot")).toHaveTextContent("Overflow #5");
  });
});
