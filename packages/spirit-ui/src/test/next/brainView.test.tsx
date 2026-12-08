import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { BrainView, brainModeLabel } from "../../next/BrainView";

describe("BrainView", () => {
  it("shows the hot-tier fallback and the standing files on open", async () => {
    const bridge = new MockBridge();
    render(<BrainView scope="global" api={bridge.brain} />);
    expect(await screen.findByTestId("brain-mode")).toHaveTextContent("Hot-tier fallback");
    expect(screen.getByText(/The Home runs on one VPS/)).toBeInTheDocument();
    expect(screen.getByText(/Keep secrets in the vault/)).toBeInTheDocument();
    expect(screen.getByText(/No mental model yet/)).toBeInTheDocument();
    expect(bridge.brainCalls.map((c) => c.call).sort()).toEqual(["snapshot", "status"]);
  });

  it("installs Hindsight with one click and flips to Active", async () => {
    const bridge = new MockBridge();
    render(<BrainView scope="demo" api={bridge.brain} />);
    await userEvent.click(await screen.findByRole("button", { name: "Install Hindsight" }));
    await waitFor(() => expect(screen.getByTestId("brain-mode")).toHaveTextContent("Active"));
    expect(screen.queryByRole("button", { name: "Install Hindsight" })).toBeNull();
    expect(bridge.brainCalls).toContainEqual({ call: "install", scope: "demo" });
  });

  it("recalls and lists hits, scoped to the view", async () => {
    const bridge = new MockBridge();
    render(<BrainView scope="demo" api={bridge.brain} />);
    await screen.findByTestId("brain-mode");
    await userEvent.type(screen.getByRole("searchbox", { name: "Recall search" }), "secrets");
    await userEvent.click(screen.getByRole("button", { name: "Recall" }));
    expect(await screen.findByTestId("brain-hits")).toHaveTextContent("decision · local");
    expect(bridge.brainCalls).toContainEqual({ call: "recall", scope: "demo", query: "secrets" });
  });

  it("runs reflect and shows the refreshed mental model", async () => {
    const bridge = new MockBridge();
    render(<BrainView scope="global" api={bridge.brain} />);
    await userEvent.click(await screen.findByRole("button", { name: "Run Reflect" }));
    expect(await screen.findByTestId("brain-reflect-result")).toHaveTextContent("via local");
    expect(await screen.findByText(/Ship the desktop first/)).toBeInTheDocument();
  });

  it("surfaces a failed load as an alert instead of a blank view", async () => {
    const bridge = new MockBridge();
    bridge.brain.status = async () => {
      throw { code: "gate", message: "Brain is down", hint: null, retryable: false };
    };
    render(<BrainView scope="global" api={bridge.brain} />);
    expect(await screen.findByTestId("brain-load-error")).toHaveTextContent("Brain is down");
  });

  it("explains when the bridge has no Brain", () => {
    render(<BrainView scope="global" api={undefined} />);
    expect(screen.getByTestId("brain-unavailable")).toBeInTheDocument();
  });

  it("labels the mode from the sidecar state", () => {
    const base = {
      scope: "global", bank: "b", memory_bytes: 0, decisions_bytes: 0,
      retained_entries: 0, unsynced_entries: 0,
    };
    expect(brainModeLabel({ ...base, mode: "hindsight", hindsight: { installed: true, version: "1" } })).toBe("Active");
    expect(brainModeLabel({ ...base, mode: "fail_open_local", hindsight: { installed: false, version: null } })).toBe("Hot-tier fallback");
  });
});
