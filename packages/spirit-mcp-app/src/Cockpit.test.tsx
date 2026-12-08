import { normalize, projectGraph, withoutRetired } from "./model";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { Cockpit } from "./Cockpit";
import { Controller } from "./controller";
import { dashboard, fakeApp, toolResult, type FakeApp } from "./test/fixtures";

const WRITE_TOOLS = ["job_pause", "job_retry", "inbox_answer", "capacity_set", "job_add"];

function mount(fake: FakeApp, data?: unknown) {
  const controller = new Controller(fake.app);
  render(<Cockpit controller={controller} app={fake.app} />);
  if (data !== undefined) act(() => fake.fireResult(data));
  act(() => controller.start());
  return controller;
}

const tab = (name: RegExp | string) => screen.getByRole("tab", { name });

beforeEach(() => {
  document.documentElement.removeAttribute("data-theme");
});
afterEach(() => {
  vi.useRealTimers();
});

describe("tabs from structuredContent", () => {
  it("renders Overview, Workers & Queue, Inbox and Sessions (global)", async () => {
    const fake = fakeApp();
    mount(fake, dashboard());

    // Overview
    expect(screen.getAllByText("vps-meadow")[0]).toBeInTheDocument();
    expect(screen.getByTestId("supervisor")).toHaveTextContent("running");
    expect(screen.getByText("fresh")).toBeInTheDocument();
    expect(screen.getByText("Read-only")).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Refresh interval" })).toHaveValue("10000");
    expect(screen.getByText("1 / 3")).toBeInTheDocument(); // workers busy / target
    expect(screen.getByText(/advised 2, override active/)).toBeInTheDocument();
    expect(screen.getByText("75%")).toBeInTheDocument(); // RAM used
    expect(screen.getByText(/4\.0 GiB available of 16\.0 GiB/)).toBeInTheDocument();
    expect(screen.getByText(/1\.5 \/ 4 cores used/)).toBeInTheDocument();
    expect(screen.queryByText("38%")).not.toBeInTheDocument(); // no CPU meter
    expect(screen.getByText("58%")).toBeInTheDocument(); // disk used
    expect(screen.getByText(/58\.0 GiB used of 100\.0 GiB · 42\.0 GiB free/)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument(); // no brake
    expect(screen.getByRole("button", { name: "Open alpha in Workers & Queue" })).toBeInTheDocument();
    expect(screen.getByText("deadbee")).toBeInTheDocument(); // short commit
    expect(screen.getByRole("button", { name: /2\s*open questions need you/ })).toBeInTheDocument();

    // Workers & Queue
    fireEvent.click(tab("Workers & Queue"));
    expect(screen.getByLabelText("Slot 1 running a-1")).toBeInTheDocument();
    expect(screen.getByLabelText("Slot 2 idle")).toBeInTheDocument();
    expect(screen.getByLabelText("Slot 3 idle")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Worker graph" })).toBeInTheDocument();
    expect(screen.getAllByTestId("graph-node").length).toBeGreaterThan(1);
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    const lane = (l: string) => within(document.querySelector(`[data-lane="${l}"]`) as HTMLElement);
    expect(lane("waiting").getByText("a-3")).toBeInTheDocument();
    expect(lane("waiting").getByText("queued behind a-2")).toBeInTheDocument();
    expect(lane("waiting").getByText("hold: deps")).toBeInTheDocument();
    expect(lane("ready").getByText("a-2")).toBeInTheDocument();
    expect(lane("running").getByText("a-1")).toBeInTheDocument();
    expect(lane("verifying").getByText("a-4")).toBeInTheDocument();
    expect(lane("blocked").getByText("a-9")).toBeInTheDocument();

    // Inbox: only open items, badge count, grouped by project
    expect(tab(/Inbox/)).toHaveTextContent("2");
    fireEvent.click(tab(/Inbox/));
    expect(screen.getByText("Postgres or SQLite?")).toBeInTheDocument();
    expect(screen.getByText("Ship beta?")).toBeInTheDocument();
    expect(screen.queryByText("ancient")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Inbox for alpha" })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Answer in chat" })).toHaveLength(2);

    // Sessions: live owners only
    fireEvent.click(tab("Sessions & Surfaces"));
    expect(screen.getByText("Antigravity · macbook")).toBeInTheDocument();
    expect(screen.getByText("StackSpirit Desktop · macbook")).toBeInTheDocument();
    expect(screen.getByText(/epoch 7/)).toBeInTheDocument();
    expect(screen.getByText("Running")).toBeInTheDocument();
    expect(screen.getByText("Idle")).toBeInTheDocument();
    expect(screen.queryByText("old transcript")).not.toBeInTheDocument();
  });

  it("is locked to the project when project_scope is given", () => {
    const fake = fakeApp();
    mount(fake, dashboard("alpha"));
    expect(screen.queryByRole("combobox", { name: "Project scope" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open alpha in Workers & Queue" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open beta in Workers & Queue" })).not.toBeInTheDocument();
    fireEvent.click(tab(/Inbox/));
    expect(screen.getByText("Postgres or SQLite?")).toBeInTheDocument();
    expect(screen.queryByText("Ship beta?")).not.toBeInTheDocument();
  });

  it("shows the empty inbox state and the brake banner only when active", () => {
    const data = dashboard() as { inbox: unknown[]; capacity: { brakes: unknown } };
    data.inbox = [];
    data.capacity.brakes = { active: true, reasons: [{ code: "ram", detail: "low memory" }] };
    mount(fakeApp(), data);
    expect(screen.getByRole("alert")).toHaveTextContent("Brake active");
    expect(screen.getByRole("alert")).toHaveTextContent("ram: low memory");
    expect(screen.queryByText(/need you/)).not.toBeInTheDocument();
    fireEvent.click(tab(/Inbox/));
    expect(screen.getByText("Nothing needs you")).toBeInTheDocument();
  });

  it("a project card filters Workers & Queue; the callout jumps to Inbox", () => {
    mount(fakeApp(), dashboard());
    fireEvent.click(screen.getByRole("button", { name: "Open beta in Workers & Queue" }));
    expect(tab("Workers & Queue")).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("b-1")).toBeInTheDocument();
    expect(screen.queryByText("a-2")).not.toBeInTheDocument();
    fireEvent.click(tab("Overview"));
    fireEvent.click(screen.getByRole("button", { name: /Open Inbox/ }));
    expect(tab(/Inbox/)).toHaveAttribute("aria-selected", "true");
  });
});

describe("read-only and live-now", () => {
  it("never calls a write tool and renders no history UI", async () => {
    const fake = fakeApp();
    mount(fake, dashboard());
    for (const name of ["Workers & Queue", /Inbox/, "Sessions & Surfaces", "Overview"]) fireEvent.click(tab(name));
    await act(async () => {
      await fake.callServerTool({ name: "fleet_ui_state", arguments: {} });
    });
    const names = fake.calls.map((c) => c.name);
    expect(names.length).toBeGreaterThan(0);
    for (const w of WRITE_TOOLS) expect(names).not.toContain(w);
    const text = document.body.textContent ?? "";
    expect(text).not.toMatch(/history|archive|transcript|sparkline|answered|dismissed/i);
    expect(document.querySelector("svg:not(.spirit-mark):not([aria-hidden]), canvas, polyline")).toBeNull();
    expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
  });

  it("only ever uses the read-tool allow-list", async () => {
    const fake = fakeApp({
      respond: (name) => (name === "fleet_ui_state" ? new Error("unknown tool") : toolResult(name === "fleet_status" ? dashboard().snapshot : [])),
    });
    const c = mount(fake);
    await act(async () => {
      await c.refresh();
    });
    const names = new Set(fake.calls.map((x) => x.name));
    expect([...names].sort()).toEqual(["fleet_queue", "fleet_status", "fleet_ui_state", "inbox_list"]);
  });
});

describe("refresh loop", () => {
  it("registers every handler at construction, before connect", () => {
    const fake = fakeApp();
    new Controller(fake.app);
    const h = fake.handlers;
    expect(h.ontoolinput).toBeTypeOf("function");
    expect(h.ontoolresult).toBeTypeOf("function");
    expect(h.ontoolcancelled).toBeTypeOf("function");
    expect(h.onhostcontextchanged).toBeTypeOf("function");
    expect(fake.calls).toHaveLength(0);
  });

  it("polls fleet_ui_state every 10s with the project scope, serialized", async () => {
    vi.useFakeTimers();
    let release: (v: unknown) => void = () => undefined;
    let inflight = 0;
    let maxInflight = 0;
    const fake = fakeApp({ respond: () => undefined });
    fake.callServerTool.mockImplementation(
      (p: { name: string; arguments?: Record<string, unknown> }) =>
        new Promise((resolve) => {
          fake.calls.push(p);
          inflight++;
          maxInflight = Math.max(maxInflight, inflight);
          release = (v) => {
            inflight--;
            resolve(v);
          };
        }),
    );
    const controller = mount(fake, dashboard("alpha"));
    expect(fake.calls).toHaveLength(0); // first paint came from the tool result
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(fake.calls).toEqual([{ name: "fleet_ui_state", arguments: { project: "alpha" } }]);
    // A manual refresh during an in-flight call must not start a second call.
    void controller.refresh();
    expect(maxInflight).toBe(1);
    await act(async () => {
      release(toolResult(dashboard("alpha")));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(maxInflight).toBeLessThanOrEqual(2);
  });

  it("pauses while the document is hidden and honours the interval selector", async () => {
    vi.useFakeTimers();
    const fake = fakeApp();
    mount(fake, dashboard());
    fireEvent.change(screen.getByRole("combobox", { name: "Refresh interval" }), { target: { value: "30000" } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(29_000);
    });
    expect(fake.calls).toHaveLength(0);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(fake.calls).toHaveLength(1);

    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    document.dispatchEvent(new Event("visibilitychange"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120_000);
    });
    expect(fake.calls).toHaveLength(1);
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    document.dispatchEvent(new Event("visibilitychange"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(fake.calls).toHaveLength(2);

    fireEvent.change(screen.getByRole("combobox", { name: "Refresh interval" }), { target: { value: "0" } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(120_000);
    });
    expect(fake.calls).toHaveLength(2);
  });

  it("falls back to fleet_status + fleet_queue + inbox_list when fleet_ui_state is absent", async () => {
    const fake = fakeApp({
      respond: (name) => {
        if (name === "fleet_ui_state") return new Error("tool not found");
        if (name === "fleet_status") return toolResult(dashboard().snapshot);
        if (name === "fleet_queue") return toolResult([]);
        return toolResult(dashboard().inbox);
      },
    });
    const c = mount(fake);
    await act(async () => {
      await c.refresh();
    });
    await waitFor(() => expect(screen.getAllByText("vps-meadow")[0]).toBeInTheDocument());
    expect(screen.getByRole("button", { name: /2\s*open questions/ })).toBeInTheDocument();
    // The next refresh skips the missing tool.
    fake.calls.length = 0;
    await act(async () => {
      await c.refresh();
    });
    expect(fake.calls.map((x) => x.name)).not.toContain("fleet_ui_state");
  });

  it("keeps the last snapshot and shows a notice when a refresh fails", async () => {
    const fake = fakeApp({ respond: () => new Error("boom") });
    const c = mount(fake, dashboard());
    await act(async () => {
      await c.refresh();
    });
    expect(screen.getAllByText("vps-meadow")[0]).toBeInTheDocument();
    expect(screen.getByText(/Showing the last snapshot/)).toBeInTheDocument();
  });
});

describe("host theme", () => {
  it("follows light and dark from onhostcontextchanged", () => {
    const fake = fakeApp({ ctx: { theme: "light" } });
    mount(fake, dashboard());
    expect(document.documentElement.dataset.theme).toBe("light");
    act(() => fake.fireContext({ theme: "dark" }));
    expect(document.documentElement.dataset.theme).toBe("dark");
    act(() => fake.fireContext({ theme: "light" }));
    expect(document.documentElement.dataset.theme).toBe("light");
  });
});

describe("chat actions follow host capabilities", () => {
  async function openJob(fake: FakeApp) {
    mount(fake, dashboard());
    fireEvent.click(tab("Workers & Queue"));
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    fireEvent.click(screen.getByRole("button", { name: /a-2/ }));
  }

  it("sends a message naming project and job when the host supports message", async () => {
    const fake = fakeApp({ caps: { message: { text: {} } } });
    await openJob(fake);
    expect(screen.queryByLabelText("Prompt to paste into chat")).not.toBeInTheDocument();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Discuss in chat" }));
    });
    expect(fake.sendMessage).toHaveBeenCalledTimes(1);
    const text = (fake.sendMessage.mock.calls[0] as unknown as [{ content: { text: string }[] }])[0].content[0]!.text;
    expect(text).toContain("a-2");
    expect(text).toContain("alpha");
    expect(await screen.findByText("Sent to chat")).toBeInTheDocument();
  });

  it("sends the inbox id and project for Answer in chat", async () => {
    const fake = fakeApp({ caps: { message: { text: {} } } });
    mount(fake, dashboard());
    fireEvent.click(tab(/Inbox/));
    await act(async () => {
      fireEvent.click(screen.getAllByRole("button", { name: "Answer in chat" })[0]!);
    });
    const text = (fake.sendMessage.mock.calls[0] as unknown as [{ content: { text: string }[] }])[0].content[0]!.text;
    expect(text).toContain("ibx-1");
    expect(text).toContain("alpha");
    expect(text).toContain("a-1");
  });

  it("copies the prompt and shows it when message is absent (global sidebar)", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const fake = fakeApp({ caps: {} });
    await openJob(fake);
    const line = screen.getByLabelText("Prompt to paste into chat") as HTMLInputElement;
    expect(line.value).toContain("a-2");
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Discuss in chat" }));
    });
    expect(writeText).toHaveBeenCalledWith(line.value);
    expect(fake.sendMessage).not.toHaveBeenCalled();
    expect(await screen.findByText(/Copied/)).toBeInTheDocument();
  });

  it("also shares structured context when only updateModelContext exists", async () => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: vi.fn(async () => undefined) } });
    const fake = fakeApp({ caps: { updateModelContext: { text: {} } } });
    await openJob(fake);
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Discuss in chat" }));
    });
    expect(fake.sendMessage).not.toHaveBeenCalled();
    expect(fake.updateModelContext).toHaveBeenCalledWith(
      expect.objectContaining({ structuredContent: expect.objectContaining({ project: "alpha", job_id: "a-2" }) }),
    );
  });
});

describe("withoutRetired", () => {
  const job = (id: string, state: string, lane: "blocked" | "ready" | "running" = "blocked") =>
    ({ project: "p", id, title: "", role: "worker", lane, state, executor: null, ageSecs: null, lastActiveSecs: null, kind: null, needs: [], waitingReason: null }) as never;
  it("hides failed fix children superseded by a later fix, keeps the latest and parked", () => {
    const out = withoutRetired([job("x", "running", "running"), job("y", "running", "running"), job("x-fix-1", "failed"), job("x-fix-2", "failed"), job("y-fix-1", "parked"), job("y-fix-2", "ready", "ready")]);
    expect(out.map((j: { id: string }) => j.id)).toEqual(["x", "y", "x-fix-2", "y-fix-1", "y-fix-2"]);
  });

  it("shows the server structure map on the overview", () => {
    mount(fakeApp(), dashboard());
    const map = screen.getByRole("group", { name: "Server structure" });
    expect(map).toBeInTheDocument();
    expect(screen.getAllByTestId("structure-project")).toHaveLength(2);
  });


  it("drops failed verify children whose parent already finished, keeps parked", () => {
    const out = withoutRetired([
      job("ss-283-x-verify-0", "failed"),
      job("ss-285-y-verify-0", "cancelled"),
      job("ss-300-z-verify-0", "parked"),
      job("live-1", "running", "running"),
      job("live-1-fix-0", "failed"),
      job("live-1-fix-1-g1", "failed"),
      job("live-1-fix-3", "failed"),
    ]);
    expect(out.map((j: { id: string }) => j.id)).toEqual(["ss-300-z-verify-0", "live-1", "live-1-fix-1-g1"]);
  });
});

describe("CPU cores under RAM", () => {
  const withHost = (host: Record<string, unknown>, running?: Record<string, unknown>) => {
    const d = dashboard() as { capacity: { host: Record<string, unknown>; running?: Record<string, unknown> } };
    d.capacity.host = { ...d.capacity.host, cpu_count: 8, ...host };
    if (running) d.capacity.running = { ...d.capacity.running, ...running };
    return d;
  };
  it("renders no CPU card or percentage, even under pressure", () => {
    mount(fakeApp(), withHost({ load1: 27.3, pressure_cpu_avg10: 60 }));
    expect(screen.queryByText("CPU")).not.toBeInTheDocument();
    expect(screen.queryByText("60%")).not.toBeInTheDocument();
    expect(screen.queryByText("100%")).not.toBeInTheDocument();
    expect(screen.queryByText(/pressure/)).not.toBeInTheDocument();
  });
  it("shows cores used as a RAM subline from load1", () => {
    mount(fakeApp(), withHost({ load1: 2.4 }));
    expect(screen.getByText(/available of 16\.0 GiB · 2\.4 \/ 8 cores used/)).toBeInTheDocument();
  });
  it("prefers running cpu_p90_cores", () => {
    mount(fakeApp(), withHost({ load1: 2.4 }, { cpu_p90_cores: 3.2 }));
    expect(screen.getByText(/3\.2 \/ 8 cores used/)).toBeInTheDocument();
  });
});

describe("ghost blocked children", () => {
  it("keeps retired verify children out of jobs and the blocked count", () => {
    const d = dashboard() as { snapshot: { snapshot: { projects: Record<string, unknown>[] } } };
    d.snapshot.snapshot.projects.push({
      name: "stackspirit",
      state: "active",
      jobs_by_state: { failed: 2, parked: 1, done: 4 },
      running: [],
      blocked: [
        { job: "ss-283-a-verify-0", state: "failed", reason: "x" },
        { job: "ss-285-b-verify-0", state: "failed", reason: "y" },
        { job: "ss-290-real", state: "parked", reason: "needs owner" },
      ],
      queue: [],
    });
    const model = normalize(d);
    const ids = model.jobs.map((j) => j.id);
    expect(ids).not.toContain("ss-283-a-verify-0");
    expect(ids).not.toContain("ss-285-b-verify-0");
    expect(ids).toContain("ss-290-real");
    expect(model.projects.find((p) => p.name === "stackspirit")?.blocked).toBe(1);
    const clean = d.snapshot.snapshot.projects[2] as unknown as { blocked: unknown[] };
    clean.blocked = clean.blocked.slice(2);
    expect(normalize(d).projects.find((p) => p.name === "stackspirit")?.blocked).toBe(1);
  });
});

describe("project-rooted worker graph", () => {
  it("renders by default with stage classes, edges, and rich inspect + List toggle", () => {
    const d = dashboard() as { snapshot: { snapshot: { projects: Record<string, unknown>[] } } };
    const alpha = d.snapshot.snapshot.projects[0] as { running: Record<string, unknown>[]; queue: Record<string, unknown>[] };
    alpha.running[0]!.last_event_age_secs = 12;
    alpha.queue.push({ job: "a-5-fix-0", title: "Fix parser", role: "worker", state: "fixing", age_secs: 5 });
    mount(fakeApp(), d);
    fireEvent.click(tab("Workers & Queue"));
    expect(screen.getByTestId("graph-home")).toHaveTextContent("vps-meadow");
    expect(screen.getAllByTestId("graph-project")).toHaveLength(2);
    expect(screen.getAllByTestId("graph-project")[0]).toHaveTextContent(/1 run · 2 ready · 1 queued · 1 attn/);
    const nodes = screen.getAllByTestId("graph-node");
    for (const stage of ["running", "reviewing", "fixing", "queued", "blocked"]) {
      expect(nodes.some((n) => n.classList.contains(`stage-${stage}`)), stage).toBe(true);
    }
    expect(screen.getAllByTestId("graph-edge").length).toBeGreaterThan(3);
    fireEvent.click(screen.getByRole("button", { name: /Job a-1,/ }));
    const detail = within(screen.getByTestId("graph-detail"));
    expect(detail.getByText("Last active")).toBeInTheDocument();
    expect(detail.getByText("12s ago")).toBeInTheDocument();
    expect(detail.getByText("claude-sonnet")).toBeInTheDocument();
    expect(detail.getByRole("button", { name: "Discuss in chat" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    expect(screen.queryByRole("img", { name: "Worker graph" })).not.toBeInTheDocument();
    expect(document.querySelectorAll("[data-project]").length).toBe(2);
  });
});

const yOf = (el: Element) => Number(/translate\(([-\d.]+) ([-\d.]+)\)/.exec(el.getAttribute("transform") ?? "")?.[2]);
const xOf = (el: Element) => Number(/translate\(([-\d.]+) ([-\d.]+)\)/.exec(el.getAttribute("transform") ?? "")?.[1]);

describe("polish: icon, server name, centered graph, rich inspect, list", () => {
  beforeEach(() => window.localStorage.clear());

  it("shows the inline StackSpirit mark in the header", () => {
    mount(fakeApp(), dashboard());
    const mark = screen.getByTestId("spirit-mark");
    expect(mark.closest("header")).not.toBeNull();
    expect(mark.tagName.toLowerCase()).toBe("svg");
    expect(mark.querySelectorAll("path").length).toBeGreaterThan(2);
    expect(document.querySelector("img, image, [href^='http']")).toBeNull();
  });

  it("renames the server inline, persists by home, and cancels with Escape", () => {
    mount(fakeApp(), dashboard());
    expect(screen.getByTestId("server-name")).toHaveTextContent("vps-meadow");
    fireEvent.click(screen.getByRole("button", { name: "Rename server" }));
    const input = screen.getByRole("textbox", { name: "Server name" });
    fireEvent.change(input, { target: { value: "Meadow Box" } });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.getByTestId("server-name")).toHaveTextContent("vps-meadow");
    fireEvent.click(screen.getByRole("button", { name: "Rename server" }));
    const again = screen.getByRole("textbox", { name: "Server name" });
    fireEvent.change(again, { target: { value: "Meadow Box" } });
    fireEvent.keyDown(again, { key: "Enter" });
    expect(screen.getByTestId("server-name")).toHaveTextContent("Meadow Box");
    expect(screen.getByRole("region", { name: "Meadow Box health" })).toBeInTheDocument();
    expect(window.localStorage.getItem("stackspirit.serverName:vps-meadow")).toBe("Meadow Box");
    fireEvent.click(tab("Workers & Queue"));
    expect(screen.getByTestId("graph-home")).toHaveTextContent("Meadow Box");
  });

  it("uses a saved name on load and survives a throwing localStorage", () => {
    window.localStorage.setItem("stackspirit.serverName:vps-meadow", "Saved Name");
    const { unmount } = render(<span />);
    unmount();
    mount(fakeApp(), dashboard());
    expect(screen.getByTestId("server-name")).toHaveTextContent("Saved Name");
  });

  it("falls back when localStorage throws", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("sandboxed");
    });
    mount(fakeApp(), dashboard());
    expect(screen.getByTestId("server-name")).toHaveTextContent("vps-meadow");
  });

  it("vertically centers home and project nodes on their workers", () => {
    const d = dashboard() as { snapshot: { snapshot: { projects: Record<string, unknown>[] } } };
    const alpha = d.snapshot.snapshot.projects[0] as { queue: Record<string, unknown>[] };
    alpha.queue.push({ job: "a-6", title: "More", role: "worker", state: "ready", age_secs: 1 });
    const model = normalize(d);
    const g = projectGraph(model, model.jobs, null);
    const childRows = (project: string) =>
      g.edges.filter((e) => e.from === `project:${project}`).map((e) => g.boxes.find((b) => b.key === e.to)!.row);
    for (const name of ["alpha", "beta"]) {
      const rows = childRows(name);
      const box = g.boxes.find((b) => b.key === `project:${name}`)!;
      expect(box.row).toBe((Math.min(...rows) + Math.max(...rows)) / 2);
    }
    const projectRows = g.boxes.filter((b) => b.kind === "project").map((b) => b.row);
    expect(g.boxes.find((b) => b.kind === "home")!.row).toBe((projectRows[0]! + projectRows[projectRows.length - 1]!) / 2);
    expect(g.boxes.find((b) => b.key === "project:alpha")!.row).toBeGreaterThan(0);

    mount(fakeApp(), d);
    fireEvent.click(tab("Workers & Queue"));
    const project = screen.getAllByTestId("graph-project")[0]!;
    const kids = screen.getAllByTestId("graph-node").filter((n) => xOf(n) === xOf(project) + 272 && yOf(n) < yOf(screen.getAllByTestId("graph-project")[1]!));
    const ys = kids.map(yOf);
    expect(kids.length).toBeGreaterThan(2);
    expect(yOf(project)).toBe((Math.min(...ys) + Math.max(...ys)) / 2);
    expect(yOf(project)).toBeGreaterThan(4);
  });

  it("inspects a worker with tokens, cost, executor and ages, and a project node", () => {
    const d = dashboard() as { snapshot: { snapshot: { projects: Record<string, unknown>[] } } };
    const alpha = d.snapshot.snapshot.projects[0] as { running: Record<string, unknown>[] };
    Object.assign(alpha.running[0]!, {
      last_event_age_secs: 7,
      tokens_input: 12400,
      tokens_output: 950,
      tokens_cache_read: 1500000,
      cost_usd: 0.4321,
      billing_mode: "api",
      node: "home",
    });
    mount(fakeApp(), d);
    fireEvent.click(tab("Workers & Queue"));
    fireEvent.click(screen.getByRole("button", { name: /Job a-1,/ }));
    const detail = within(screen.getByTestId("graph-detail"));
    expect(detail.getByText("12.4k in · 950 out · 1.5M cache")).toBeInTheDocument();
    expect(detail.getByText("$0.43")).toBeInTheDocument();
    expect(detail.getByText("claude-sonnet")).toBeInTheDocument();
    expect(detail.getByText("1h 2m")).toBeInTheDocument();
    expect(detail.getByText("7s ago")).toBeInTheDocument();
    expect(screen.getByLabelText("Slot 1 running a-1")).toHaveTextContent("$0.43");
    fireEvent.click(screen.getByRole("button", { name: "Project alpha" }));
    expect(within(screen.getByTestId("graph-detail")).getByText("Last merge")).toBeInTheDocument();
  });

  it("never doubles the waiting prefix and keeps lanes tidy in the list", () => {
    const d = dashboard() as { snapshot: { snapshot: { projects: Record<string, unknown>[] } } };
    const alpha = d.snapshot.snapshot.projects[0] as { queue: Record<string, unknown>[] };
    alpha.queue[1]!.waiting_reason = "waiting: waiting: deps";
    const model = normalize(d);
    expect(model.jobs.find((j) => j.id === "a-3")!.waitingReason).toBe("deps");
    mount(fakeApp(), d);
    fireEvent.click(tab("Workers & Queue"));
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    expect(screen.getByText("hold: deps")).toBeInTheDocument();
    expect(screen.queryByText(/waiting: waiting:/)).not.toBeInTheDocument();
    expect(document.querySelectorAll(".lanes .lane").length).toBeGreaterThan(3);
    for (const lane of document.querySelectorAll("[data-lane]")) expect(lane.querySelector("h3")).not.toBeNull();
  });
});

describe("screenshot fixes", () => {
  it("lists title on its own row and keeps slot meta free of stray separators", () => {
    mount(fakeApp(), dashboard());
    fireEvent.click(tab("Workers & Queue"));
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    const head = document.querySelector(".job-head")!;
    expect(head.querySelector(".job-title")).toBeNull();
    expect(head.querySelector(".stage")).not.toBeNull();
    expect(document.querySelector(".job > .job-title")).not.toBeNull();
    for (const m of document.querySelectorAll(".slot-meta span")) expect(m.textContent).not.toMatch(/^·/);
  });
});
