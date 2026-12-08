import { useEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

import type { BrainGraphEdgeView, BrainGraphNodeView, BrainGraphView } from "../bridge/wire";
import "./next.css";

export type BrainNodeFilter = "all" | "entity" | "decision" | "fact" | "job" | "session";

export const BRAIN_NODE_FILTERS: ReadonlyArray<{ id: BrainNodeFilter; label: string }> = [
  { id: "all", label: "All" },
  { id: "entity", label: "Entities" },
  { id: "decision", label: "Decisions" },
  { id: "fact", label: "Facts" },
  { id: "job", label: "Jobs" },
  { id: "session", label: "Sessions" },
];

const KIND_ORDER = ["entity", "decision", "fact", "job", "session", "topic"];
const KNOWN_KINDS = new Set(KIND_ORDER);

/** CSS modifier carrying the kind colour (see `.nx-bg__k-*` in next.css). */
function kindClass(kind: string): string {
  return KNOWN_KINDS.has(kind) ? kind : "other";
}

export interface Placed {
  node: BrainGraphNodeView;
  x: number;
  y: number;
}

function kindRank(kind: string): number {
  const index = KIND_ORDER.indexOf(kind);
  return index === -1 ? KIND_ORDER.length : index;
}

/**
 * Deterministic, non-overlapping layout: nodes sorted by (kind, weight desc, label, id) are
 * dealt onto concentric rings whose capacity keeps neighbours at least `SPACING` apart.
 */
export function layoutGraph(nodes: BrainGraphNodeView[]): Placed[] {
  const SPACING = 96;
  const sorted = [...nodes].sort(
    (a, b) =>
      kindRank(a.kind) - kindRank(b.kind) ||
      b.weight - a.weight ||
      a.label.localeCompare(b.label) ||
      a.id.localeCompare(b.id),
  );
  const placed: Placed[] = [];
  let index = 0;
  let ring = 0;
  while (index < sorted.length) {
    if (ring === 0 && sorted.length <= 1) {
      const only = sorted[index];
      if (only) placed.push({ node: only, x: 0, y: 0 });
      break;
    }
    const radius = SPACING * 1.25 + ring * SPACING * 1.1;
    const capacity = Math.max(6, Math.floor((2 * Math.PI * radius) / SPACING));
    const count = Math.min(capacity, sorted.length - index);
    for (let slot = 0; slot < count; slot += 1) {
      const node = sorted[index + slot];
      if (!node) continue;
      const angle = -Math.PI / 2 + (2 * Math.PI * slot) / count + ring * 0.35;
      placed.push({ node, x: Math.cos(angle) * radius, y: Math.sin(angle) * radius });
    }
    index += count;
    ring += 1;
  }
  return placed;
}

/** Ids lit by a query: highlighted nodes plus the endpoints of highlighted edges (1 hop). */
export function highlightSets(graph: BrainGraphView): { nodes: Set<string>; edges: Set<string>; active: boolean } {
  const seeds = new Set(graph.nodes.filter((n) => n.highlighted).map((n) => n.id));
  const active = seeds.size > 0 || graph.edges.some((e) => e.highlighted);
  const nodes = new Set(seeds);
  const edges = new Set<string>();
  for (const edge of graph.edges) {
    if (edge.highlighted || seeds.has(edge.source) || seeds.has(edge.target)) {
      edges.add(edge.id);
      nodes.add(edge.source);
      nodes.add(edge.target);
    }
  }
  return { nodes, edges, active };
}

interface View {
  x: number;
  y: number;
  k: number;
}

/** The SVG user space is a fixed canvas centred on the origin; CSS scales it to the frame. */
const VIEW_W = 800;
const VIEW_H = 420;
const MIN_ZOOM = 0.4;
const MAX_ZOOM = 2.5;
const RESET: View = { x: 0, y: 0, k: 1 };
const PILL_H = 28;

const clampZoom = (k: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, k));

function truncate(label: string, max = 22): string {
  return label.length > max ? `${label.slice(0, max - 1)}…` : label;
}

function pillWidth(label: string): number {
  return Math.round(truncate(label).length * 6.4 + 36);
}

/** Zoom by `factor` keeping the canvas point `(px, py)` stationary. */
export function zoomAt(view: View, factor: number, px = 0, py = 0): View {
  const k = clampZoom(view.k * factor);
  const ratio = k / view.k;
  return { k, x: px - (px - view.x) * ratio, y: py - (py - view.y) * ratio };
}

/** The view that frames `bounds` inside the canvas (never zoomed in past 1x). */
export function fitView(bounds: { x: number; y: number; w: number; h: number }): View {
  const k = clampZoom(Math.min(1, VIEW_W / bounds.w, VIEW_H / bounds.h));
  const cx = bounds.x + bounds.w / 2;
  const cy = bounds.y + bounds.h / 2;
  return { k, x: -cx * k, y: -cy * k };
}

/** Calm loading state shaped like the loaded graph frame, so the layout never jumps. */
export function BrainGraphSkeleton() {
  return (
    <div className="nx-bg nx-bg--loading" data-testid="brain-graph-loading" role="status" aria-live="polite">
      <div className="nx-bg__frame">
        <div className="nx-bg__canvas nx-bg__canvas--skeleton">
          <div className="nx-bg__skeleton" aria-hidden="true">
            <span className="nx-bg__skeleton-node" style={{ left: "18%", top: "30%" }} />
            <span className="nx-bg__skeleton-node" style={{ left: "46%", top: "18%" }} />
            <span className="nx-bg__skeleton-node" style={{ left: "62%", top: "52%" }} />
            <span className="nx-bg__skeleton-node" style={{ left: "30%", top: "64%" }} />
            <span className="nx-bg__skeleton-node" style={{ left: "74%", top: "26%" }} />
          </div>
          <p className="nx-bg__loading-text">Building knowledge graph…</p>
        </div>
      </div>
      <aside className="nx-bg__panel nx-bg__panel--skeleton" aria-hidden="true">
        <span className="nx-bg__skeleton-line" />
        <span className="nx-bg__skeleton-line nx-bg__skeleton-line--short" />
        <span className="nx-bg__skeleton-line" />
      </aside>
    </div>
  );
}

/** Calm empty state for a brand-new Brain. */
export function BrainGraphBlank() {
  return (
    <div className="nx-bg__blank" data-testid="brain-graph-blank" role="status">
      <h4>Nothing in the graph yet</h4>
      <p>
        Memories, decisions and the connections between them will appear here as the orchestrator
        works and reflects.
      </p>
    </div>
  );
}

export function BrainGraph({
  graph,
  filter,
  highlightActive,
}: {
  graph: BrainGraphView;
  filter: BrainNodeFilter;
  /** When false, query highlighting is ignored (no recall has run). */
  highlightActive: boolean;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const [hovered, setHovered] = useState<string | null>(null);
  const [manual, setManual] = useState<{ key: string; view: View } | null>(null);
  const [animate, setAnimate] = useState(false);
  const [ready, setReady] = useState(false);
  const [dragging, setDragging] = useState(false);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const drag = useRef<{ x: number; y: number; moved: number } | null>(null);
  const suppressClick = useRef(false);

  const visibleNodes = useMemo(
    () => graph.nodes.filter((n) => filter === "all" || n.kind === filter),
    [graph.nodes, filter],
  );
  const placed = useMemo(() => layoutGraph(visibleNodes), [visibleNodes]);
  const byId = useMemo(() => new Map(placed.map((p) => [p.node.id, p])), [placed]);
  const allById = useMemo(() => new Map(graph.nodes.map((n) => [n.id, n])), [graph.nodes]);
  const visibleEdges = useMemo(
    () => graph.edges.filter((e) => byId.has(e.source) && byId.has(e.target)),
    [graph.edges, byId],
  );
  const lit = useMemo(() => highlightSets(graph), [graph]);
  const dimming = highlightActive && lit.active;

  const bounds = useMemo(() => {
    const pad = 60;
    if (placed.length === 0) return { x: -200, y: -150, w: 400, h: 300 };
    const xs = placed.flatMap((p) => [p.x - pillWidth(p.node.label) / 2, p.x + pillWidth(p.node.label) / 2]);
    const ys = placed.map((p) => p.y);
    const minX = Math.min(...xs) - pad;
    const maxX = Math.max(...xs) + pad;
    const minY = Math.min(...ys) - pad;
    const maxY = Math.max(...ys) + pad;
    return { x: minX, y: minY, w: maxX - minX, h: maxY - minY };
  }, [placed]);

  // A manual pan/zoom is only valid for the layout it was made on; a new layout refits.
  const fitKey = `${filter}|${placed.length}|${Math.round(bounds.w)}x${Math.round(bounds.h)}`;
  const fit = useMemo(() => fitView(bounds), [bounds]);
  const view = manual && manual.key === fitKey ? manual.view : fit;
  const setView = (next: View, smooth: boolean) => {
    setAnimate(smooth);
    setManual({ key: fitKey, view: next });
  };

  useEffect(() => {
    const frame = requestAnimationFrame(() => setReady(true));
    return () => cancelAnimationFrame(frame);
  }, []);

  const selectedNode = selected ? allById.get(selected) ?? null : null;
  const neighbors = useMemo(() => {
    if (!selectedNode) return [] as Array<{ edge: BrainGraphEdgeView; other: BrainGraphNodeView }>;
    const rows: Array<{ edge: BrainGraphEdgeView; other: BrainGraphNodeView }> = [];
    for (const edge of graph.edges) {
      const otherId = edge.source === selectedNode.id ? edge.target : edge.target === selectedNode.id ? edge.source : null;
      const other = otherId ? allById.get(otherId) : undefined;
      if (other) rows.push({ edge, other });
    }
    return rows;
  }, [graph.edges, allById, selectedNode]);

  /** Client pixel -> canvas user space (centred on the origin). */
  const toCanvas = (clientX: number, clientY: number) => {
    const rect = svgRef.current?.getBoundingClientRect();
    if (!rect || rect.width === 0 || rect.height === 0) return { px: 0, py: 0, scale: 1 };
    const scale = Math.max(VIEW_W / rect.width, VIEW_H / rect.height);
    const offX = (rect.width - VIEW_W / scale) / 2;
    const offY = (rect.height - VIEW_H / scale) / 2;
    return {
      px: (clientX - rect.left - offX) * scale - VIEW_W / 2,
      py: (clientY - rect.top - offY) * scale - VIEW_H / 2,
      scale,
    };
  };

  // Wheel zoom needs a non-passive listener so the page does not scroll underneath.
  const wheelRef = useRef<(event: WheelEvent) => void>(() => undefined);
  useEffect(() => {
    wheelRef.current = (event) => {
      event.preventDefault();
      const { px, py } = toCanvas(event.clientX, event.clientY);
      setView(zoomAt(view, Math.exp(-event.deltaY * 0.0015), px, py), false);
    };
  });
  const hasSvg = placed.length > 0;
  useEffect(() => {
    const svg = svgRef.current;
    if (!svg) return undefined;
    const handler = (event: WheelEvent) => wheelRef.current(event);
    svg.addEventListener("wheel", handler, { passive: false });
    return () => svg.removeEventListener("wheel", handler);
  }, [hasSvg]);

  const onPointerDown = (event: ReactPointerEvent<SVGSVGElement>) => {
    if (event.button !== 0) return;
    drag.current = { x: event.clientX, y: event.clientY, moved: 0 };
    suppressClick.current = false;
    event.currentTarget.setPointerCapture?.(event.pointerId);
  };
  const onPointerMove = (event: ReactPointerEvent<SVGSVGElement>) => {
    const start = drag.current;
    if (!start) return;
    const dx = event.clientX - start.x;
    const dy = event.clientY - start.y;
    start.moved += Math.abs(dx) + Math.abs(dy);
    start.x = event.clientX;
    start.y = event.clientY;
    if (start.moved < 4) return;
    if (!dragging) setDragging(true);
    const { scale } = toCanvas(event.clientX, event.clientY);
    setView({ ...view, x: view.x + dx * scale, y: view.y + dy * scale }, false);
  };
  const endDrag = () => {
    const state = drag.current;
    drag.current = null;
    if (state && state.moved >= 4) {
      // The click that follows a drag must not select or deselect anything.
      suppressClick.current = true;
      setTimeout(() => {
        suppressClick.current = false;
      }, 0);
    }
    setDragging(false);
  };

  const center = (id: string) => {
    const target = byId.get(id);
    if (!target) return;
    const k = Math.max(view.k, 1);
    setView({ k, x: -target.x * k, y: -target.y * k }, true);
  };

  const emphasised = hovered ?? selected;

  return (
    <div className="nx-bg" data-testid="brain-graph">
      <div className="nx-bg__frame">
        <div className={`nx-bg__canvas${dragging ? " nx-bg__canvas--dragging" : ""}`}>
          <div className="nx-bg__tools" role="group" aria-label="Graph view controls">
            <button type="button" className="nx-bg__tool" aria-label="Zoom in" onClick={() => setView(zoomAt(view, 1.25), true)}>
              +
            </button>
            <button type="button" className="nx-bg__tool" aria-label="Zoom out" onClick={() => setView(zoomAt(view, 0.8), true)}>
              −
            </button>
            <button type="button" className="nx-bg__tool nx-bg__tool--text" aria-label="Fit to view" onClick={() => setView(fit, true)}>
              Fit
            </button>
            <button type="button" className="nx-bg__tool nx-bg__tool--text" aria-label="Reset view" onClick={() => setView(RESET, true)}>
              Reset
            </button>
          </div>
          {placed.length === 0 ? (
            <p className="nx-bg__empty nx-bg__empty--canvas" role="status" data-testid="brain-graph-empty">
              No nodes of this type yet.
            </p>
          ) : (
            <svg
              ref={svgRef}
              role="img"
              aria-label="Brain knowledge graph"
              className={`nx-bg__svg${ready ? " nx-bg__svg--ready" : ""}`}
              viewBox={`${-VIEW_W / 2} ${-VIEW_H / 2} ${VIEW_W} ${VIEW_H}`}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={endDrag}
              onPointerCancel={endDrag}
              onClick={() => {
                if (!suppressClick.current) setSelected(null);
              }}
            >
              <g
                data-testid="brain-graph-viewport"
                data-zoom={view.k.toFixed(2)}
                className={`nx-bg__viewport${animate ? " nx-bg__viewport--smooth" : ""}`}
                style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.k})` }}
              >
                {visibleEdges.map((edge) => {
                  const a = byId.get(edge.source);
                  const b = byId.get(edge.target);
                  if (!a || !b) return null;
                  const on = lit.edges.has(edge.id);
                  const mx = (a.x + b.x) / 2;
                  const my = (a.y + b.y) / 2;
                  const len = Math.hypot(b.x - a.x, b.y - a.y) || 1;
                  const bend = Math.min(40, len * 0.14);
                  const cx = mx + (-(b.y - a.y) / len) * bend;
                  const cy = my + ((b.x - a.x) / len) * bend;
                  const touching = emphasised !== null && (edge.source === emphasised || edge.target === emphasised);
                  const dim = dimming && !on;
                  return (
                    <g key={edge.id} className={dim ? "nx-bg--dim" : undefined}>
                      <path
                        data-testid={`brain-edge-${edge.id}`}
                        data-highlighted={dimming && on ? "true" : "false"}
                        className={`nx-bg__edge${dimming && on ? " nx-bg__edge--hi" : ""}${touching ? " nx-bg__edge--active" : ""}`}
                        d={`M ${a.x} ${a.y} Q ${cx} ${cy} ${b.x} ${b.y}`}
                      />
                      {touching || (dimming && on) ? (
                        <text className="nx-bg__edge-label" x={(a.x + 2 * cx + b.x) / 4} y={(a.y + 2 * cy + b.y) / 4 - 4}>
                          {edge.relation}
                        </text>
                      ) : null}
                    </g>
                  );
                })}
                {placed.map(({ node, x, y }) => {
                  const on = lit.nodes.has(node.id);
                  const width = pillWidth(node.label);
                  const select = () => {
                    if (!suppressClick.current) setSelected(node.id);
                  };
                  return (
                    <g
                      key={node.id}
                      role="button"
                      tabIndex={0}
                      aria-label={`${node.label} (${node.kind})`}
                      data-testid={`brain-node-${node.id}`}
                      data-kind={node.kind}
                      data-dimmed={dimming && !on ? "true" : "false"}
                      data-highlighted={dimming && on ? "true" : "false"}
                      className={`nx-bg__node nx-bg__k-${kindClass(node.kind)}${selected === node.id ? " nx-bg__node--selected" : ""}${dimming && on ? " nx-bg__node--hi" : ""}${dimming && !on ? " nx-bg--dim" : ""}`}
                      transform={`translate(${x} ${y})`}
                      onPointerDown={(event) => event.stopPropagation()}
                      onPointerEnter={() => setHovered(node.id)}
                      onPointerLeave={() => setHovered(null)}
                      onFocus={() => setHovered(node.id)}
                      onBlur={() => setHovered(null)}
                      onClick={(event) => {
                        event.stopPropagation();
                        select();
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          select();
                        }
                      }}
                    >
                      <title>{node.label}</title>
                      <rect className="nx-bg__pill" x={-width / 2} y={-PILL_H / 2} width={width} height={PILL_H} rx={9} />
                      <circle className="nx-bg__dot" cx={-width / 2 + 14} cy={0} r={4} />
                      <text className="nx-bg__label" x={-width / 2 + 25} y={4}>
                        {truncate(node.label)}
                      </text>
                    </g>
                  );
                })}
              </g>
            </svg>
          )}
        </div>
      </div>
      <aside className="nx-bg__panel" aria-label="Node details" data-testid="brain-graph-detail">
        {selectedNode ? (
          <>
            <h4>{selectedNode.label}</h4>
            <span className={`nx-bg__kind nx-bg__k-${kindClass(selectedNode.kind)}`} data-testid="brain-detail-kind">
              {selectedNode.kind}
            </span>
            <p className="nx-bg__summary">{selectedNode.summary || "No summary."}</p>
            {selectedNode.timestamp ? <p className="nx-bg__rel">{selectedNode.timestamp}</p> : null}
            {neighbors.length > 0 ? (
              <ul className="nx-bg__links" aria-label="Connected nodes">
                {neighbors.map(({ edge, other }) => (
                  <li key={edge.id}>
                    <span className="nx-bg__rel">{edge.relation}</span>
                    <button
                      type="button"
                      className="nx-bg__link"
                      onClick={() => {
                        setSelected(other.id);
                        center(other.id);
                      }}
                    >
                      {other.label}
                    </button>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="nx-bg__empty">No connections.</p>
            )}
          </>
        ) : (
          <p className="nx-bg__empty">Select a node to inspect it.</p>
        )}
      </aside>
    </div>
  );
}
