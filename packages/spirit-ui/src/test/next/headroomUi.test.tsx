import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { HeadroomStatusView } from "../../bridge/wire";
import { ComposerStats } from "../../next/ComposerBar";
import { GeneralSettings, type HeadroomApi } from "../../next/GeneralSettings";

// Preview data: hand-built typed statuses, not real sidecar output.
const base: HeadroomStatusView = {
  enabled: true,
  installed: true,
  healthy: true,
  mode: "cache",
  tokens_saved: 0,
  compression_ratio: null,
  compressors: [],
  routing: false,
};

function api(status: HeadroomStatusView) {
  const state = { current: status };
  const calls: string[] = [];
  const impl: HeadroomApi = {
    headroomStatus: vi.fn(async () => state.current),
    headroomToggle: vi.fn(async (enabled: boolean) => {
      calls.push(`toggle:${enabled}`);
      state.current = { ...state.current, enabled };
      return state.current;
    }),
    headroomInstall: vi.fn(async () => {
      calls.push("install");
      state.current = { ...state.current, installed: true };
      return state.current;
    }),
  };
  return { impl, calls };
}

function renderCard(impl: HeadroomApi) {
  render(<GeneralSettings theme="system" onTheme={() => {}} headroomApi={impl} />);
}

const usage = {
  context_tokens_used: 2_000,
  context_limit: 100_000,
  input_tokens: 26_000,
  output_tokens: 20_000,
  cache_read_tokens: 26_000,
  turns: 2,
  cost_usd: null,
};

describe("Headroom settings card", () => {
  const cases: Array<[string, HeadroomStatusView, string]> = [
    ["disabled", { ...base, enabled: false }, "Disabled"],
    ["configured, not routing", base, "Configured · not routing"],
    ["ready, no traffic", { ...base, routing: true }, "Ready · no traffic yet"],
    ["active", { ...base, routing: true, tokens_saved: 1200 }, "Active · Cache Mode"],
    ["not installed", { ...base, installed: false }, "Bypassed / Not installed"],
    ["routing with zero savings is not active", { ...base, routing: true, tokens_saved: 0 }, "Ready · no traffic yet"],
  ];
  it.each(cases)("shows %s", async (_n, status, text) => {
    renderCard(api(status).impl);
    await waitFor(() => expect(screen.getByTestId("headroom-status")).toHaveTextContent(text));
    if (text.startsWith("Active")) {
      expect(screen.getByTestId("headroom-savings")).toHaveTextContent("1,200 tok saved");
    } else {
      expect(screen.queryByTestId("headroom-savings")).toBeNull();
    }
  });

  it("says the sidecar is external when bypassed", async () => {
    renderCard(api({ ...base, installed: false }).impl);
    expect(await screen.findByText(/never bundled inside the app/)).toBeInTheDocument();
    expect(screen.getByText(/not available here/)).toBeInTheDocument();
  });

  it("toggles and re-reads status", async () => {
    const { impl, calls } = api(base);
    renderCard(impl);
    await screen.findByText("Configured · not routing");
    await userEvent.click(screen.getByRole("switch", { name: "Enable Headroom" }));
    await screen.findByText("Disabled");
    expect(calls).toEqual(["toggle:false"]);
    expect(impl.headroomStatus).toHaveBeenCalledTimes(2);
  });

  it("installs only on click, then re-reads", async () => {
    const { impl, calls } = api({ ...base, installed: false });
    renderCard(impl);
    await screen.findByText("Bypassed / Not installed");
    expect(impl.headroomInstall).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Install" }));
    await screen.findByText("Configured · not routing");
    expect(calls).toEqual(["install"]);
  });

  it("shows a typed install failure honestly", async () => {
    const { impl } = api({ ...base, installed: false });
    impl.headroomInstall = async () => {
      throw { code: "gate", message: "uv is not installed", hint: null, retryable: false };
    };
    renderCard(impl);
    await userEvent.click(await screen.findByRole("button", { name: "Install" }));
    expect(await screen.findByTestId("headroom-error")).toHaveTextContent("uv is not installed");
    expect(screen.getByTestId("headroom-status")).toHaveTextContent("Bypassed / Not installed");
  });
});

describe("Headroom composer line", () => {
  async function line(headroom?: HeadroomStatusView | null) {
    render(<ComposerStats usage={usage} headroom={headroom} />);
    await userEvent.click(screen.getByTestId("usage-pill-tokens"));
    return screen.queryByTestId("headroom-saved-line");
  }

  it("shows real savings", async () => {
    const el = await line({ ...base, routing: true, tokens_saved: 12_840 });
    expect(el).toHaveTextContent("Headroom: 12.8K tok saved · Cache Mode");
  });

  it.each([
    ["absent", null],
    ["disabled", { ...base, enabled: false, tokens_saved: 500, routing: true }],
    ["bypassed", { ...base, installed: false, tokens_saved: 500 }],
    ["zero savings", { ...base, routing: true, tokens_saved: 0 }],
    ["not routing", { ...base, tokens_saved: 500 }],
  ] as Array<[string, HeadroomStatusView | null]>)("renders nothing when %s", async (_n, status) => {
    expect(await line(status)).toBeNull();
  });
});
