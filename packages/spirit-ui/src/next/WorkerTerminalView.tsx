import { useEffect, useMemo, useRef, useState } from "react";

import { toSpiritError } from "../bridge/errors";
import type { TerminalSnapshotView } from "../bridge/SpiritBridge";
import { useFleetStore } from "../state/fleetStore";

/**
 * A true read-only terminal pane for a stock CLI session (Claude Code, Gemini CLI,
 * Antigravity, Codex CLI ...). It renders the exact tmux output from the Always-On
 * Machine in monospace. It never wraps or reformats the CLI into chat bubbles and never
 * sends input to the pane.
 */

const FG = ["#1b2a20", "#e5736a", "#7fcf8a", "#e0c070", "#6fa8e8", "#c58ae0", "#6fd0c8", "#d8e0d4"];
const FG_BRIGHT = ["#5f6b5d", "#ff958b", "#a5eaa9", "#f4dc92", "#93c3ff", "#dfaaff", "#93e8e0", "#ffffff"];

interface Style {
  color?: string;
  background?: string;
  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
  underline?: boolean;
  inverse?: boolean;
}

export interface TerminalSpan {
  text: string;
  style: Style;
}

function xterm256(n: number): string | undefined {
  if (n < 0 || n > 255) return undefined;
  if (n < 8) return FG[n];
  if (n < 16) return FG_BRIGHT[n - 8];
  if (n >= 232) {
    const v = 8 + (n - 232) * 10;
    return `rgb(${v},${v},${v})`;
  }
  const i = n - 16;
  const level = (k: number) => (k === 0 ? 0 : 55 + k * 40);
  return `rgb(${level(Math.floor(i / 36))},${level(Math.floor((i % 36) / 6))},${level(i % 6)})`;
}

function applySgr(current: Style, params: number[]): Style {
  let style = { ...current };
  for (let i = 0; i < params.length; i += 1) {
    const p = params[i] ?? 0;
    if (p === 0) style = {};
    else if (p === 1) style.bold = true;
    else if (p === 2) style.dim = true;
    else if (p === 3) style.italic = true;
    else if (p === 4) style.underline = true;
    else if (p === 7) style.inverse = true;
    else if (p === 22) {
      style.bold = false;
      style.dim = false;
    } else if (p === 23) style.italic = false;
    else if (p === 24) style.underline = false;
    else if (p === 27) style.inverse = false;
    else if (p >= 30 && p <= 37) style.color = FG[p - 30];
    else if (p === 39) style.color = undefined;
    else if (p >= 40 && p <= 47) style.background = FG[p - 40];
    else if (p === 49) style.background = undefined;
    else if (p >= 90 && p <= 97) style.color = FG_BRIGHT[p - 90];
    else if (p >= 100 && p <= 107) style.background = FG_BRIGHT[p - 100];
    else if (p === 38 || p === 48) {
      const key = p === 38 ? "color" : "background";
      if (params[i + 1] === 5) {
        style[key] = xterm256(params[i + 2] ?? -1);
        i += 2;
      } else if (params[i + 1] === 2) {
        const [r, g, b] = [params[i + 2], params[i + 3], params[i + 4]].map((v) =>
          Math.max(0, Math.min(255, v ?? 0)),
        );
        style[key] = `rgb(${r},${g},${b})`;
        i += 4;
      }
    }
  }
  return style;
}

/** Splits sanitized terminal text into styled spans. Only SGR sequences are understood. */
export function parseTerminal(text: string): TerminalSpan[] {
  const spans: TerminalSpan[] = [];
  let style: Style = {};
  let last = 0;
  const sgr = /\u001b\[([0-9;:]*)m/g;
  let match: RegExpExecArray | null;
  while ((match = sgr.exec(text)) !== null) {
    if (match.index > last) spans.push({ text: text.slice(last, match.index), style });
    const params = (match[1] ?? "").split(/[;:]/).map((v) => (v === "" ? 0 : Number(v)));
    style = applySgr(style, params);
    last = match.index + match[0].length;
  }
  if (last < text.length) spans.push({ text: text.slice(last), style });
  // Defence in depth: the host already sanitizes, but never render a stray escape.
  return spans.map((span) => ({ ...span, text: span.text.replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, "") }));
}

/** The plain text of a capture, with every colour sequence removed. */
export function plainTerminalText(text: string): string {
  return text.replace(/\u001b\[[0-9;:]*m/g, "");
}

function spanCss(style: Style): React.CSSProperties {
  const css: React.CSSProperties = {};
  const fg = style.inverse ? (style.background ?? "#0d120f") : style.color;
  const bg = style.inverse ? (style.color ?? "#d8e0d4") : style.background;
  if (fg) css.color = fg;
  if (bg) css.backgroundColor = bg;
  if (style.bold) css.fontWeight = 700;
  if (style.dim) css.opacity = 0.65;
  if (style.italic) css.fontStyle = "italic";
  if (style.underline) css.textDecoration = "underline";
  return css;
}

const WT_CSS = `/* Raw terminal pane: monospace, no chat bubbles. */
.nx-wt { margin-top: 16px; border: 1px solid var(--nx-line); border-radius: 10px; overflow: hidden; }
.nx-wt__bar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 8px 12px; background: #131a15; color: #cdedb0; border-bottom: 1px solid #1e2a22; }
.nx-wt__badge { font: 600 11px/1 var(--nx-font-mono, ui-monospace, monospace); letter-spacing: 0.04em; text-transform: uppercase; padding: 4px 8px; border-radius: 999px; background: #1e5b36; color: #cdedb0; }
.nx-wt__state { font-size: 12px; opacity: 0.8; margin-right: auto; }
.nx-wt__btn { font-size: 12px; padding: 4px 10px; border-radius: 6px; border: 1px solid #2e7f48; background: transparent; color: #cdedb0; cursor: pointer; }
.nx-wt__btn:hover { background: #1e2a22; }
.nx-wt__screen { margin: 0; padding: 12px 14px; height: 420px; overflow: auto; background: #0d120f; color: #d8e0d4; font: 12.5px/1.45 var(--nx-font-mono, ui-monospace, SFMono-Regular, Menlo, Consolas, monospace); white-space: pre; tab-size: 8; }
.nx-wt__err { margin: 0; padding: 8px 14px; background: #2a1512; color: #ff958b; font-size: 12px; }`;

export interface WorkerTerminalViewProps {
  sessionId: string;
}

export function WorkerTerminalView({ sessionId }: WorkerTerminalViewProps) {
  const bridge = useFleetStore((state) => state.bridge);
  const sessions = bridge?.sessions;
  const [snapshot, setSnapshot] = useState<TerminalSnapshotView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [paused, setPaused] = useState(false);
  const [copied, setCopied] = useState(false);
  const screen = useRef<HTMLPreElement>(null);
  const stick = useRef(true);

  const readTerminal = sessions?.readTerminal;
  const streamTerminal = sessions?.streamTerminal;

  useEffect(() => {
    if (paused) return;
    const onSnapshot = (next: TerminalSnapshotView) => {
      setSnapshot(next);
      setError(null);
    };
    const onError = (caught: unknown) => setError(toSpiritError(caught).message);
    if (streamTerminal) return streamTerminal(sessionId, onSnapshot, onError);
    if (!readTerminal) return;
    let stopped = false;
    const tick = () =>
      readTerminal(sessionId).then(
        (next) => !stopped && onSnapshot(next),
        (caught) => !stopped && onError(caught),
      );
    void tick();
    const timer = window.setInterval(() => void tick(), 1500);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
  }, [paused, sessionId, streamTerminal, readTerminal]);

  const spans = useMemo(() => (snapshot ? parseTerminal(snapshot.text) : []), [snapshot]);

  useEffect(() => {
    const el = screen.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [spans]);

  if (!readTerminal && !streamTerminal) return null;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(plainTerminalText(snapshot?.text ?? ""));
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setError("Copy is not available here.");
    }
  };

  return (
    <section className="nx-wt" aria-label="Session terminal" data-testid="worker-terminal">
      <style>{WT_CSS}</style>
      <div className="nx-wt__bar">
        <span className="nx-wt__badge" data-testid="terminal-badge">
          Read-only stock CLI terminal
        </span>
        <span className="nx-wt__state" role="status" data-testid="terminal-status">
          {paused ? "Paused" : snapshot ? "Live" : "Connecting…"}
          {snapshot?.truncated ? " · older output trimmed" : ""}
        </span>
        <button type="button" className="nx-wt__btn" onClick={() => setPaused((v) => !v)}>
          {paused ? "Resume" : "Pause"}
        </button>
        <button type="button" className="nx-wt__btn" onClick={() => void copy()} disabled={!snapshot}>
          {copied ? "Copied" : "Copy output"}
        </button>
      </div>
      {error ? (
        <p className="nx-wt__err" role="alert" data-testid="terminal-error">
          {error}
        </p>
      ) : null}
      <pre
        ref={screen}
        className="nx-wt__screen"
        tabIndex={0}
        aria-label="Terminal output"
        data-testid="terminal-screen"
        onScroll={(event) => {
          const el = event.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
      >
        {spans.map((span, index) => (
          <span key={index} style={spanCss(span.style)}>
            {span.text}
          </span>
        ))}
      </pre>
    </section>
  );
}
