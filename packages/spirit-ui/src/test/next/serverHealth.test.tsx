import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { harnessLabel, parseExecutor, executorProviderLabel } from "../../domain/executor";
import { ContextPanel } from "../../next/ContextPanel";
import { coresUsedDisplay, useServerHealth } from "../../next/health";
import { ServerPage } from "../../next/ServerPage";
import { useShellUi } from "../../next/shellUi";
import { providerModel } from "../../next/summary";
import { resetFleetStore } from "../../state/fleetStore";
import { seedStore } from "../render";
import { renderHook } from "@testing-library/react";

async function seededBusy() {
  const bridge = new MockBridge("busy");
  const host = (await bridge.hosts.list())[0];
  if (host) await bridge.connection.connect(host.id);
  const fleet = await bridge.fleet.refresh();
  seedStore(fleet, { bridge });
  return fleet;
}

afterEach(() => {
  resetFleetStore();
  useShellUi.getState().closePanel();
});

describe("CPU cores sit under RAM, with no CPU meter", () => {
  it("formats load1 over cpu_count as cores used", () => {
    expect(coresUsedDisplay({ load1: 9.7, cpu_count: 8 })).toBe("9.7 / 8 cores used");
  });

  it("feeds the sidebar load from RAM only", async () => {
    await seededBusy();
    const { result } = renderHook(() => useServerHealth());
    expect(result.current.coresUsedText).toMatch(/cores used$/);
    expect(result.current.coresUsedText).not.toMatch(/%|pressure/);
    expect(result.current.load?.source).toBe("RAM");
  });
});

describe("executor labels", () => {
  it("names provider, harness and model", () => {
    expect(executorProviderLabel("claude")).toBe("Anthropic");
    expect(executorProviderLabel("deepseek")).toBe("DeepSeek");
    expect(executorProviderLabel("mistral")).toBe("Mistral");
    expect(harnessLabel("claude-code")).toBe("Claude Code");
    expect(harnessLabel("acp")).toBe("ACP");
    expect(harnessLabel("other")).toBe("other");
    const executor = parseExecutor("claude-code:claude-sonnet-5-5@medium");
    expect(executor.display).toBe("Claude Sonnet 5.5 · medium");
    expect(providerModel({ executor } as never)).toBe("Anthropic · Claude Code · Claude Sonnet 5.5 · medium");
  });
});

describe("details panel and structure", () => {
  it("ContextPanel shows Provider and Harness", async () => {
    const fleet = await seededBusy();
    const claude = fleet.running.find((worker) => worker.executor?.harness === "claude-code");
    expect(claude).toBeDefined();
    useShellUi.getState().openPanel({ kind: "job", project: claude!.project, jobId: claude!.job_id });
    render(<ContextPanel project={null} onOpenServer={() => {}} onOpenWorkers={() => {}} onOpenSession={() => {}} />);
    const panel = screen.getByTestId("details-panel");
    expect(panel).toHaveTextContent("ProviderAnthropic");
    expect(panel).toHaveTextContent("HarnessClaude Code");
  });

  it("Structure lists queued leaves", async () => {
    await seededBusy();
    render(
      <ServerPage
        serverLabel="vps"
        onOpenProject={() => {}}
        onFormCluster={() => {}}
        onPromote={() => {}}
      />,
    );
    const map = screen.getByRole("group", { name: "Server structure" });
    expect(map.textContent).toMatch(/queued · /);
  });
});
