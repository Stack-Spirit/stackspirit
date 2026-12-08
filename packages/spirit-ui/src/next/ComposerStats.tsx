import {
  useEffect,
  useId,
  useRef,
  useState,
  type ReactNode,
} from "react";

import {
  cacheHitPercent,
  contextReading,
  formatCompactTokens,
  formatExactTokens,
  tokenTotal,
  type TelemetryUsage,
} from "./ContextMeter";
import type { HeadroomStatusView } from "../bridge/wire";

export type HeadroomState = "active" | "ready" | "configured" | "bypassed" | "disabled";

/**
 * Classifies the typed Headroom status. `routing` alone is never proof of live traffic:
 * Active needs routing and a positive `tokens_saved`. Absent status yields null.
 */
export function headroomState(status: HeadroomStatusView | null | undefined): HeadroomState | null {
  if (!status) return null;
  if (!status.installed) return "bypassed";
  if (!status.enabled) return "disabled";
  if (!status.healthy) return "bypassed";
  if (!status.routing) return "configured";
  return status.tokens_saved > 0 ? "active" : "ready";
}

export function headroomModeLabel(mode: string): string {
  const m = mode.trim();
  if (!m) return "Cache Mode";
  return `${m.charAt(0).toUpperCase()}${m.slice(1)} Mode`;
}

export const HEADROOM_STATE_LABEL: Record<HeadroomState, string> = {
  active: "Active",
  ready: "Ready · no traffic yet",
  configured: "Configured · not routing",
  bypassed: "Bypassed / Not installed",
  disabled: "Disabled",
};

/** The composer line, or null unless real savings were reported. */
export function headroomSavedLine(status: HeadroomStatusView | null | undefined): string | null {
  if (headroomState(status) !== "active" || !status) return null;
  return `Headroom: ${formatCompactTokens(status.tokens_saved)} tok saved · ${headroomModeLabel(status.mode)}`;
}

/** Which chat the bar sits under; every chat renders the same bar. */
export type ComposerSurface = "global" | "project" | "local" | "setup";

export function surfaceLabel(surface: ComposerSurface): string {
  if (surface === "global") return "Global Orchestrator";
  if (surface === "project") return "Project Orchestrator";
  if (surface === "local") return "Local Chat";
  return "Setup";
}

export function surfaceOf(session: string): ComposerSurface {
  if (session === "global") return "global";
  if (session === "local") return "local";
  if (session === "setup") return "setup";
  return "project";
}

export interface ComposerStatsProps {
  usage?: TelemetryUsage | null;
  /** Kept so every surface passes the same props; the bar itself no longer shows them. */
  surface?: ComposerSurface;
  model?: string | null;
  effort?: string | null;
  workspace?: string | null;
  /** Compacts the session; the context popup shows the button only when this is set. */
  onCompact?: () => void;
  /** True while a compaction runs: the button reads "Compacting…" and is disabled. */
  compacting?: boolean;
  /** The session is read-only (a writer lease is held elsewhere): Compact is disabled. */
  readOnly?: boolean;
  /** Real typed Headroom status; the saved-tokens line shows only when it is active. */
  headroom?: HeadroomStatusView | null;
}

const RING_SIZE = 14;
const RING_RADIUS = 5.5;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function GaugeIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true" className="nx-stat__icon">
      <path d="M2.2 11.5a6 6 0 1 1 11.6 0" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      <path d="M8 10.2 10.4 6" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
      <circle cx="8" cy="10.4" r="1" fill="currentColor" />
    </svg>
  );
}

function DatabaseIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true" className="nx-stat__icon">
      <ellipse cx="8" cy="3.8" rx="5" ry="2" fill="none" stroke="currentColor" strokeWidth="1.3" />
      <path d="M3 3.8v8.4c0 1.1 2.2 2 5 2s5-.9 5-2V3.8M3 8c0 1.1 2.2 2 5 2s5-.9 5-2" fill="none" stroke="currentColor" strokeWidth="1.3" />
    </svg>
  );
}

function Ring({ percent }: { percent: number }) {
  const c = RING_SIZE / 2;
  return (
    <svg width={RING_SIZE} height={RING_SIZE} viewBox={`0 0 ${RING_SIZE} ${RING_SIZE}`} aria-hidden="true" className="nx-stat__icon">
      <circle className="nx-context-meter__track" cx={c} cy={c} r={RING_RADIUS} fill="none" strokeWidth="2" />
      <circle
        className="nx-context-meter__value"
        cx={c}
        cy={c}
        r={RING_RADIUS}
        fill="none"
        strokeWidth="2"
        strokeLinecap="round"
        strokeDasharray={RING_CIRCUMFERENCE}
        strokeDashoffset={RING_CIRCUMFERENCE * (1 - percent / 100)}
        transform={`rotate(-90 ${c} ${c})`}
      />
    </svg>
  );
}

export interface PopRow {
  label: string;
  value: string;
}

/**
 * One stat trigger with a popup that opens on hover or click and closes on
 * Escape, outside click or mouse leave (when it was only hovered).
 */
function StatPopover({
  part,
  testId,
  popTestId,
  title,
  rows,
  children,
  ariaLabel,
  footer,
}: {
  part: string;
  testId: string;
  popTestId: string;
  title: string;
  rows: PopRow[];
  children: ReactNode;
  ariaLabel: string;
  footer?: ReactNode;
}) {
  const [hover, setHover] = useState(false);
  const [pinned, setPinned] = useState(false);
  const id = useId();
  const root = useRef<HTMLSpanElement>(null);
  const open = hover || pinned;

  useEffect(() => {
    if (!pinned) return;
    const onPointer = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setPinned(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setPinned(false);
        setHover(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [pinned]);

  useEffect(() => {
    if (!hover || pinned) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setHover(false);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [hover, pinned]);

  return (
    <span
      className="nx-stat-wrap"
      ref={root}
      data-part={part}
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
    >
      <button
        type="button"
        className="nx-stat"
        data-testid={testId}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={id}
        aria-label={ariaLabel}
        onClick={() => setPinned((value) => !value)}
      >
        {children}
      </button>
      {open ? (
        <div id={id} className="nx-stat-pop" role="dialog" aria-label={title} data-testid={popTestId}>
          <div className="nx-stat-pop__title">{title}</div>
          <dl className="nx-stat-pop__rows">
            {rows.map((row) => (
              <div key={row.label}>
                <dt>{row.label}</dt>
                <dd>{row.value}</dd>
              </div>
            ))}
          </dl>
          {footer}
        </div>
      ) : null}
    </span>
  );
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

function formatRate(rate: number): string {
  return rate >= 10 ? String(Math.round(rate)) : rate.toFixed(1);
}

function formatCost(cost: number): string {
  return cost > 0 && cost < 0.01 ? "<$0.01" : `$${cost.toFixed(2)}`;
}

/**
 * The quiet stats bar under the composer, as in DeepSeek Harness: speed, tokens and
 * context, each with a hover/click popup. A group renders only when the engine reported
 * it, so a fresh session shows nothing instead of dashes.
 */
export function ComposerStats({ usage, onCompact, compacting = false, readOnly = false, headroom = null }: ComposerStatsProps) {
  const turns = usage?.turns ?? 0;
  const steps = usage?.steps ?? 0;
  const rate = usage?.tokens_per_second ?? 0;
  const total = usage ? tokenTotal(usage) : null;
  const showTokens = total !== null && total > 0;
  const hit = usage ? cacheHitPercent(usage) : null;
  const context = usage ? contextReading(usage) : null;
  const cost = usage?.cost_usd ?? null;

  const headroomLine = headroomSavedLine(headroom);
  const groups: ReactNode[] = [];

  if (usage && (turns > 0 || rate > 0)) {
    const parts: string[] = [];
    if (turns > 0) parts.push(plural(turns, "turn"));
    if (steps > 0) parts.push(plural(steps, "step"));
    const rows: PopRow[] = [];
    if (turns > 0) rows.push({ label: "Turns", value: String(turns) });
    if (steps > 0) {
      rows.push({ label: "Steps", value: String(steps) });
      if (turns > 0) rows.push({ label: "Steps / turn", value: (steps / turns).toFixed(1) });
    }
    if (rate > 0) rows.push({ label: "Output speed", value: `${formatRate(rate)} tok/s` });
    groups.push(
      <StatPopover
        key="turn"
        part="turn"
        testId="usage-pill-turns"
        popTestId="usage-popover-turns"
        title="Turns & speed"
        ariaLabel="Turn and speed details"
        rows={rows}
      >
        <GaugeIcon />
        <span>
          {turns > 0 ? <span>{plural(turns, "turn")}</span> : null}
          {steps > 0 ? (
            <>
              {turns > 0 ? " " : null}
              <span className="nx-usage-steps" data-testid="usage-pill-steps">{plural(steps, "step")}</span>
            </>
          ) : null}
          {rate > 0 ? (
            <>
              {parts.length > 0 ? " · " : null}
              <span data-testid="usage-pill-rate">{formatRate(rate)} tok/s</span>
            </>
          ) : null}
        </span>
      </StatPopover>,
    );
  }

  if (usage && showTokens && total !== null) {
    const rows: PopRow[] = [];
    if (usage.input_tokens != null) rows.push({ label: "Input", value: formatExactTokens(usage.input_tokens) });
    if (usage.output_tokens != null) rows.push({ label: "Output", value: formatExactTokens(usage.output_tokens) });
    if (usage.reasoning_tokens != null) rows.push({ label: "Reasoning", value: formatExactTokens(usage.reasoning_tokens) });
    if (usage.cache_read_tokens != null) rows.push({ label: "Cache read", value: formatExactTokens(usage.cache_read_tokens) });
    if (usage.cache_write_tokens != null) rows.push({ label: "Cache write", value: formatExactTokens(usage.cache_write_tokens) });
    if (hit !== null) rows.push({ label: "Cache hit", value: `${hit}%` });
    rows.push({ label: "Total", value: formatExactTokens(total) });
    if (cost !== null && cost >= 0) rows.push({ label: "Cost", value: formatCost(cost) });
    groups.push(
      <StatPopover
        key="tokens"
        part="tokens"
        testId="usage-pill-tokens"
        popTestId="usage-popover-tokens"
        title="Token usage"
        ariaLabel="Token usage details"
        rows={rows}
        footer={
          headroomLine ? (
            <div className="nx-stat-pop__note" data-testid="headroom-saved-line">
              {headroomLine}
            </div>
          ) : null
        }
      >
        <DatabaseIcon />
        <span>
          {formatCompactTokens(total)} tok
          {hit !== null ? (
            <>
              {" · "}
              <span data-testid="usage-pill-cache">Cache hit {hit}%</span>
            </>
          ) : null}
        </span>
      </StatPopover>,
    );
  }

  if (context) {
    groups.push(
      <StatPopover
        key="window"
        part="window"
        testId="context-meter"
        popTestId="context-popover"
        title="Context window"
        ariaLabel={`Context ${context.percent}% used`}
        rows={[
          { label: "Used", value: formatExactTokens(context.used) },
          { label: "Limit", value: formatExactTokens(context.limit) },
          { label: "Remaining", value: formatExactTokens(Math.max(0, context.limit - context.used)) },
          { label: "Usage", value: `${context.percent}%` },
        ]}
        footer={
          onCompact ? (
            <button
              type="button"
              className="nx-stat-pop__action"
              data-testid="context-compact"
              disabled={readOnly || compacting}
              aria-busy={compacting}
              onClick={onCompact}
            >
              {compacting ? "Compacting…" : "Compact session"}
            </button>
          ) : null
        }
      >
        <Ring percent={context.percent} />
        <span>{context.percent}%</span>
      </StatPopover>,
    );
  }

  return (
    <div className="nx-usage-pills nx-stats" data-testid="usage-stats" role="group" aria-label="Chat usage">
      {groups}
    </div>
  );
}

/** The dock row under the card; it always reserves its height so metrics never shift layout. */
export function ComposerDock(props: ComposerStatsProps) {
  return (
    <div className="nx-composer-dock" data-testid="composer-dock">
      <ComposerStats {...props} />
    </div>
  );
}
