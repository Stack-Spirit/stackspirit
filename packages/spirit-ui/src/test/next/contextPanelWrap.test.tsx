import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { ContextPanel } from "../../next/ContextPanel";
import { useShellUi } from "../../next/shellUi";
import { resetFleetStore } from "../../state/fleetStore";
import { seedStore } from "../render";

const css = readFileSync(resolve(__dirname, "../../next/theme.css"), "utf8");

/** Returns the declaration block of the first rule whose selector list is exactly `selector`. */
function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`).exec(css);
  if (!match) throw new Error(`no rule for ${selector}`);
  return match[1] ?? "";
}

afterEach(() => {
  resetFleetStore();
  useShellUi.getState().closePanel();
});

describe("context panel long-value wrapping", () => {
  it("renders long job ids and model names inside the key/value list", async () => {
    const bridge = new MockBridge("busy");
    const host = (await bridge.hosts.list())[0];
    if (host) await bridge.connection.connect(host.id);
    const fleet = await bridge.fleet.refresh();
    const running = fleet.running[0];
    if (!running) throw new Error("busy fixture has no running job");
    seedStore(fleet, { bridge });
    useShellUi.getState().openPanel({ kind: "job", project: running.project, jobId: running.job_id });
    render(
      <ContextPanel
        project={running.project}
        onOpenServer={() => {}}
        onOpenWorkers={() => {}}
        onOpenSession={() => {}}
      />,
    );
    const panel = screen.getByTestId("details-panel");
    const list = panel.querySelector("dl.nx-kv");
    expect(list).not.toBeNull();
    expect(list?.querySelectorAll("dd").length).toBeGreaterThan(0);
  });

  it("lets the panel, section, grid and every dd shrink and wrap", () => {
    expect(rule(".nx-drawer__body")).toMatch(/min-width: 0;/);
    expect(rule(".nx-drawer__body")).toMatch(/overflow-x: hidden;/);
    expect(rule(".nx-panel__section")).toMatch(/min-width: 0;/);
    expect(rule(".nx-panel__section")).toMatch(/overflow-wrap: anywhere;/);
    expect(rule(".nx-kv")).toMatch(/grid-template-columns: minmax\(0, max-content\) minmax\(0, 1fr\);/);
    expect(rule(".nx-kv dd")).toMatch(/min-width: 0;/);
    expect(rule(".nx-kv dd")).toMatch(/overflow-wrap: anywhere;/);
    expect(rule(".nx-kv dt")).toMatch(/min-width: 0;/);
  });

  it("wraps the job id and title instead of ellipsising them", () => {
    expect(rule(".nx-job-head .nx-row__id")).toMatch(/white-space: normal;/);
    expect(rule(".nx-job-head .nx-row__id")).toMatch(/overflow-wrap: anywhere;/);
    expect(rule(".nx-job-title")).toMatch(/overflow-wrap: anywhere;/);
  });
});
