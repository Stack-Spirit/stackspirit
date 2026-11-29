import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import type { SpiritBridge } from "../../bridge/SpiritBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetShellUi, useShellUi } from "../../next/shellUi";
import { parseTerminal, plainTerminalText } from "../../next/WorkerTerminalView";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

const bridges: MockBridge[] = [];

afterEach(() => {
  for (const bridge of bridges.splice(0)) bridge.dispose?.();
  resetConversations();
  resetShellUi();
  resetFleetStore();
});

describe("terminal text parsing", () => {
  it("turns SGR colours into styled spans and strips them for copy", () => {
    const text = "\u001b[1;31merr\u001b[0m plain \u001b[38;5;82mgreen\u001b[0m";
    const spans = parseTerminal(text);
    expect(spans.map((s) => s.text)).toEqual(["err", " plain ", "green"]);
    expect(spans[0]?.style.bold).toBe(true);
    expect(spans[0]?.style.color).toBeTruthy();
    expect(spans[1]?.style).toEqual({});
    expect(plainTerminalText(text)).toBe("err plain green");
  });

  it("never renders a stray control character", () => {
    expect(parseTerminal("a\u0007b\u001b[2Jc").map((s) => s.text).join("")).toBe("ab[2Jc");
  });
});

describe("Open session terminal", () => {
  it("renders the raw live terminal pane, read-only, with copy", async () => {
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
    act(() => {
      useShellUi.getState().openPanel({ kind: "job", project: worker!.project, jobId: worker!.job_id });
    });
    const panel = await screen.findByTestId("details-panel");
    await user.click(await within(panel).findByRole("button", { name: "Open session" }));

    const terminal = await screen.findByTestId("worker-terminal");
    expect(within(terminal).getByTestId("terminal-badge")).toHaveTextContent("Read-only stock CLI terminal");
    const screenEl = await within(terminal).findByTestId("terminal-screen");
    await waitFor(() => expect(screenEl.textContent).toContain("Claude Code"));
    expect(screenEl.tagName).toBe("PRE");
    expect(bridge.terminalReads[0]).toBe(worker!.session_id);
    // No input control exists: the pane is read-only.
    expect(within(terminal).queryByRole("textbox")).not.toBeInTheDocument();

    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    await user.click(within(terminal).getByRole("button", { name: "Copy output" }));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    expect(writeText.mock.calls[0]?.[0]).toContain("cargo test");
    expect(writeText.mock.calls[0]?.[0]).not.toContain("\u001b");

    await user.click(within(terminal).getByRole("button", { name: "Pause" }));
    expect(within(terminal).getByTestId("terminal-status")).toHaveTextContent("Paused");
  });
});
