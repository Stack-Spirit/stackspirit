import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { MockBridge } from "../../bridge/MockBridge";
import { BrainView, cleanStatusText } from "../../next/BrainView";
import { fitView, highlightSets, layoutGraph, zoomAt } from "../../next/BrainGraph";

async function openGraph() {
  await userEvent.click(await screen.findByRole("tab", { name: /^Graph/ }));
}

async function fixture() {
  const bridge = new MockBridge();
  return { bridge, graph: await bridge.brain.graph("global") };
}

// jsdom has no PointerEvent; a MouseEvent subclass carries clientX/clientY through fireEvent.
if (typeof window.PointerEvent === "undefined") {
  class PointerEventPolyfill extends MouseEvent {
    pointerId: number;
    constructor(type: string, init: MouseEventInit & { pointerId?: number } = {}) {
      super(type, init);
      this.pointerId = init.pointerId ?? 1;
    }
  }
  (window as unknown as { PointerEvent: unknown }).PointerEvent = PointerEventPolyfill;
}

describe("layoutGraph", () => {
  it("is deterministic and never overlaps nodes", async () => {
    const { graph } = await fixture();
    const a = layoutGraph(graph.nodes);
    const b = layoutGraph([...graph.nodes].reverse());
    expect(a.map((p) => [p.node.id, p.x, p.y])).toEqual(b.map((p) => [p.node.id, p.x, p.y]));
    for (let i = 0; i < a.length; i += 1) {
      for (let j = i + 1; j < a.length; j += 1) {
        const p = a[i];
        const q = a[j];
        if (!p || !q) continue;
        expect(Math.hypot(p.x - q.x, p.y - q.y)).toBeGreaterThan(60);
      }
    }
  });
});

describe("highlightSets", () => {
  it("includes 1-hop neighbours of matched nodes", async () => {
    const bridge = new MockBridge();
    const graph = await bridge.brain.graph("global", "vault");
    const lit = highlightSets(graph);
    expect(lit.active).toBe(true);
    expect(lit.nodes.has("n-vault")).toBe(true);
    expect(lit.nodes.has("n-ssh")).toBe(true);
    expect(lit.nodes.has("n-f1")).toBe(false);
  });
});

describe("BrainView graph", () => {
  it("renders nodes, filters by kind and inspects a node with neighbours", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    expect(await screen.findByTestId("brain-node-n-d1")).toHaveAttribute("data-kind", "decision");
    await userEvent.click(screen.getByRole("button", { name: "Decisions" }));
    expect(screen.queryByTestId("brain-node-n-vault")).toBeNull();
    expect(screen.getByTestId("brain-node-n-d1")).toBeInTheDocument();
    await userEvent.click(screen.getByTestId("brain-node-n-d1"));
    expect(screen.getByTestId("brain-detail-kind")).toHaveTextContent("decision");
    const links = screen.getByRole("list", { name: "Connected nodes" });
    expect(links).toHaveTextContent("decided_for");
    expect(links).toHaveTextContent("supersedes");
    await userEvent.click(screen.getByRole("button", { name: "Secret vault" }));
    expect(screen.getByRole("complementary", { name: "Node details" })).toHaveTextContent("Secret vault");
  });

  it("recall dims unrelated nodes and highlights the subgraph", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="demo" api={bridge.brain} />);
    await openGraph();
    await screen.findByTestId("brain-node-n-d1");
    await userEvent.type(screen.getByRole("searchbox", { name: "Recall search" }), "vault");
    await userEvent.click(screen.getByRole("button", { name: "Recall" }));
    await waitFor(() => expect(screen.getByTestId("brain-node-n-f1")).toHaveAttribute("data-dimmed", "true"));
    expect(screen.getByTestId("brain-node-n-vault")).toHaveAttribute("data-highlighted", "true");
    expect(screen.getByTestId("brain-edge-e1")).toHaveAttribute("data-highlighted", "true");
    expect(bridge.brainCalls).toContainEqual({ call: "graph", scope: "demo", query: "vault" });
  });

  it("opens on Documents and fetches the graph only when Graph is opened", async () => {
    const bridge = new MockBridge();
    render(<BrainView scope="global" api={bridge.brain} />);
    expect(await screen.findByText(/Keep secrets in the vault/)).toBeVisible();
    expect(screen.getByRole("tab", { name: "Documents" })).toHaveAttribute("aria-selected", "true");
    expect(bridge.brainCalls.some((c) => c.call === "graph")).toBe(false);
    await openGraph();
    expect(await screen.findByTestId("brain-graph")).toBeInTheDocument();
    expect(bridge.brainCalls.filter((c) => c.call === "graph")).toHaveLength(1);
    expect(screen.getByRole("tab", { name: /^Graph · \d+$/ })).toBeInTheDocument();
  });

  it("shows a loading state, then an empty state for a brand-new brain", async () => {
    const bridge = new MockBridge();
    let release: (() => void) | undefined;
    bridge.brain.graph = (scope) =>
      new Promise((resolve) => {
        release = () => resolve({ scope, nodes: [], edges: [] } as never);
      });
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    expect(await screen.findByTestId("brain-graph-loading")).toHaveTextContent("Building knowledge graph…");
    await waitFor(() => expect(release).toBeDefined());
    release?.();
    expect(await screen.findByTestId("brain-graph-blank")).toHaveTextContent(/orchestrator works and reflects/);
    expect(screen.queryByTestId("brain-graph-loading")).toBeNull();
  });

  it("zoom, fit and reset controls update the viewport", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    await screen.findByTestId("brain-graph");
    const zoomOf = () => Number(screen.getByTestId("brain-graph-viewport").getAttribute("data-zoom"));
    const fit = zoomOf();
    await userEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(zoomOf()).toBeGreaterThan(fit);
    await userEvent.click(screen.getByRole("button", { name: "Fit to view" }));
    expect(zoomOf()).toBeCloseTo(fit, 2);
    await userEvent.click(screen.getByRole("button", { name: "Reset view" }));
    expect(zoomOf()).toBeCloseTo(1, 2);
  });

  it("wheel zooms within 0.4x-2.5x", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    const svg = (await screen.findByRole("img", { name: "Brain knowledge graph" })) as unknown as SVGSVGElement;
    for (let i = 0; i < 40; i += 1) fireEvent.wheel(svg, { deltaY: -400 });
    expect(screen.getByTestId("brain-graph-viewport")).toHaveAttribute("data-zoom", "2.50");
    for (let i = 0; i < 80; i += 1) fireEvent.wheel(svg, { deltaY: 400 });
    expect(screen.getByTestId("brain-graph-viewport")).toHaveAttribute("data-zoom", "0.40");
  });

  it("drag pans and the click after a drag does not deselect", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    await userEvent.click(await screen.findByTestId("brain-node-n-d1"));
    const svg = screen.getByRole("img", { name: "Brain knowledge graph" });
    const viewport = screen.getByTestId("brain-graph-viewport");
    const before = viewport.style.transform;
    fireEvent.pointerDown(svg, { clientX: 10, clientY: 10, button: 0 });
    fireEvent.pointerMove(svg, { clientX: 60, clientY: 40 });
    fireEvent.pointerUp(svg);
    fireEvent.click(svg);
    expect(viewport.style.transform).not.toBe(before);
    expect(screen.getByTestId("brain-detail-kind")).toBeInTheDocument();
    await new Promise((r) => setTimeout(r, 5));
    fireEvent.click(svg);
    expect(screen.queryByTestId("brain-detail-kind")).toBeNull();
  });

  it("clicking a neighbour selects it and centres it", async () => {
    const { bridge } = await fixture();
    render(<BrainView scope="global" api={bridge.brain} />);
    await openGraph();
    await userEvent.click(await screen.findByTestId("brain-node-n-d1"));
    await userEvent.click(screen.getByRole("button", { name: "Secret vault" }));
    expect(screen.getByRole("complementary", { name: "Node details" })).toHaveTextContent("Secret vault");
    expect(screen.getByTestId("brain-graph-viewport").style.transform).toMatch(/scale\(/);
  });
});

describe("view math", () => {
  it("zoomAt keeps the anchor fixed and clamps", () => {
    const next = zoomAt({ x: 10, y: 20, k: 1 }, 2, 100, 50);
    expect(next.k).toBe(2);
    expect(100 - (100 - 10) * 2).toBe(next.x);
    expect(zoomAt({ x: 0, y: 0, k: 2.4 }, 2).k).toBe(2.5);
    expect(zoomAt({ x: 0, y: 0, k: 0.5 }, 0.1).k).toBe(0.4);
  });

  it("fitView centres the bounds", () => {
    const v = fitView({ x: 0, y: 0, w: 1600, h: 400 });
    expect(v.k).toBe(0.5);
    expect(v.x).toBeCloseTo(-400);
  });
});

describe("cleanStatusText", () => {
  it("strips ANSI and box-drawing artifacts", () => {
    expect(cleanStatusText("\u001b[31m┌──┐\u001b[0m hindsight CLI missing │ using local")).toBe(
      "hindsight CLI missing using local",
    );
  });

  it("is shown cleanly in the reflect result", async () => {
    const bridge = new MockBridge();
    bridge.brain.reflect = async (scope) => ({
      scope,
      via: "local",
      fallback_reason: "\u001b[33m╭─╮ profile missing ╰─╯\u001b[0m",
      mental_model_bytes: 10,
    });
    render(<BrainView scope="global" api={bridge.brain} />);
    await userEvent.click(await screen.findByRole("button", { name: "Run Reflect" }));
    const result = await screen.findByTestId("brain-reflect-result");
    expect(result).toHaveTextContent("profile missing");
    expect(result.textContent).not.toContain("\u001b");
    expect(result.textContent).not.toMatch(/[─-╿]/);
  });
});
