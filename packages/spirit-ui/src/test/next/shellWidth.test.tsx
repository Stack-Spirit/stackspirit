import { render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { resetConversations } from "../../next/conversations";
import { NextShell } from "../../next/NextShell";
import { resetFleetStore, useFleetStore } from "../../state/fleetStore";

afterEach(() => {
  window.localStorage.clear();
});

describe("shell sidebar width", () => {
  it("defaults to the 280px reference width", async () => {
    window.localStorage.clear();
    resetFleetStore();
    resetConversations();
    const { getByTestId } = render(<NextShell bridge={new MockBridge("busy")} />);
    await waitFor(() => expect(useFleetStore.getState().hostsLoaded).toBe(true));
    expect(getByTestId("next-shell").style.getPropertyValue("--nx-side-w")).toBe("280px");
  });
});
