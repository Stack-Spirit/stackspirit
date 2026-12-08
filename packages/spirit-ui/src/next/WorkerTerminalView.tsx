import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "react";

import { toSpiritError } from "../bridge/errors";
import type { SessionEventView } from "../bridge/wire";
import { executorProviderLabel, harnessLabel } from "../domain/executor";
import { useFleet, useFleetStore, useHosts, useSelectedHostId } from "../state/fleetStore";
import { findJob } from "./summary";

/**
 * The full-height embedded terminal for a worker session.
 *
 * A live session streams raw PTY bytes (`bridge.terminal`) into a real `xterm.js`
 * emulator, read-only. A finished session whose tmux slot was reused by a newer job is
 * replayed from its durable event log as terminal-style text in the same pane; it never
 * becomes an event list.
 *
 * The header drives the ss-230 handoff: **Take over in terminal** (live worker, cancels the
 * headless turn and flips the PTY to writable), **Resume in terminal** (finished session,
 * idle slot or `Overflow #{overflow}`) and **Release** (syncs the transcript back and returns the
 * pane to read-only / finished).
 */

/** Meadow terminal palette: deep green-black ground, soft sprout foreground. */
export const MEADOW_TERMINAL_THEME = {
  background: "#0d120f",
  foreground: "#d8e0d4",
  cursor: "#cdedb0",
  cursorAccent: "#0d120f",
  selectionBackground: "#2e7f4866",
  black: "#1b2a20",
  red: "#e5736a",
  green: "#7fcf8a",
  yellow: "#e0c070",
  blue: "#6fa8e8",
  magenta: "#c58ae0",
  cyan: "#6fd0c8",
  white: "#d8e0d4",
  brightBlack: "#5f6b5d",
  brightRed: "#ff958b",
  brightGreen: "#a5eaa9",
  brightYellow: "#f4dc92",
  brightBlue: "#93c3ff",
  brightMagenta: "#dfaaff",
  brightCyan: "#93e8e0",
  brightWhite: "#ffffff",
};

const FONT_FAMILY = 'ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace';
/** Most event pages read when replaying a finished session. */
const MAX_TRANSCRIPT_PAGES = 40;


export interface WorkerTerminalViewProps {
  project: string;
  jobId: string;
  sessionId: string;
  onBack: () => void;
}

type Phase = "connecting" | "live" | "interactive" | "finished";

function tone(kind: string): string {
  if (kind.startsWith("tool.")) return "\u001b[33m";
  if (kind === "assistant.message") return "\u001b[32m";
  if (kind === "error") return "\u001b[31m";
  if (kind === "user.message") return "\u001b[36m";
  return "\u001b[2m";
}

/** One event rendered as terminal text (CRLF line ends, SGR colour only). */
export function transcriptLine(event: SessionEventView): string {
  // eslint-disable-next-line no-control-regex
  const clean = (text: string) => text.replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, "");
  const time = /T(\d{2}:\d{2}:\d{2})/.exec(event.at)?.[1] ?? event.at;
  let out = `\u001b[2m${clean(time)}\u001b[0m ${tone(event.kind)}${clean(event.summary)}\u001b[0m\r\n`;
  if (event.detail && event.detail !== event.summary) {
    for (const line of event.detail.split(/\r?\n/)) out += `  \u001b[2m${clean(line)}\u001b[0m\r\n`;
  }
  return out;
}

export function WorkerTerminalView({ project, jobId, sessionId, onBack }: WorkerTerminalViewProps) {
  const bridge = useFleetStore((state) => state.bridge);
  const fleet = useFleet();
  const hosts = useHosts();
  const selectedHostId = useSelectedHostId();
  const found = findJob(fleet, project, jobId);
  const running = fleet?.running.find((card) => card.project === project && card.job_id === jobId);
  const executor = running?.executor ?? found?.job.executor ?? null;

  const pane = useRef<HTMLDivElement>(null);
  const [phase, setPhase] = useState<Phase>("connecting");
  const [slot, setSlot] = useState<number | null>(null);
  const [attachHint, setAttachHint] = useState<string | null>(null);
  const [replay, setReplay] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [overflow, setOverflow] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  /** Bumped after a handoff so the effect reopens the PTY in the new mode. */
  const [epoch, setEpoch] = useState(0);
  const openMode = useRef<"read_only" | "interactive">("read_only");

  const terminalApi = bridge?.terminal;
  const tail = bridge?.fleet.sessionTail;

  useEffect(() => {
    const host = pane.current;
    if (!host || !terminalApi) return;
    let disposed = false;
    let terminalId: string | null = null;
    const cleanups: (() => void)[] = [];

    const term = new Terminal({
      fontFamily: FONT_FAMILY,
      fontSize: 13,
      lineHeight: 1.25,
      cursorBlink: true,
      scrollback: 20000,
      smoothScrollDuration: 120,
      allowProposedApi: true,
      theme: MEADOW_TERMINAL_THEME,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new WebLinksAddon());
    term.open(host);
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => webgl.dispose());
      term.loadAddon(webgl);
    } catch {
      // No WebGL: xterm keeps its DOM renderer.
    }
    const safeFit = () => {
      try {
        fit.fit();
      } catch {
        // Hidden or zero-sized pane: fit on the next resize.
      }
    };
    safeFit();

    // Copy / paste. Cmd (macOS) or Ctrl+Shift (elsewhere); a bare Ctrl+C stays SIGINT.
    term.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown") return true;
      const key = event.key.toLowerCase();
      const chord = event.metaKey || (event.ctrlKey && event.shiftKey);
      if (chord && key === "c" && term.hasSelection()) {
        void navigator.clipboard?.writeText(term.getSelection());
        return false;
      }
      if (chord && key === "v") {
        void navigator.clipboard?.readText().then((text) => term.paste(text));
        return false;
      }
      return true;
    });

    if (typeof ResizeObserver !== "undefined") {
      const observer = new ResizeObserver(() => safeFit());
      observer.observe(host);
      cleanups.push(() => observer.disconnect());
    }

    const finish = () => {
      if (!disposed) setPhase("finished");
    };

    const startTranscript = async () => {
      setReplay(true);
      term.write("\u001b[2m# Session transcript (replay). The live terminal slot was reused.\u001b[0m\r\n\r\n");
      if (!tail) {
        term.write("\u001b[2mThis connection cannot read the session log.\u001b[0m\r\n");
        finish();
        return;
      }
      let cursor: number | null = null;
      let wrote = false;
      for (let page = 0; page < MAX_TRANSCRIPT_PAGES && !disposed; page += 1) {
        const result = await tail(project, sessionId, cursor);
        if (result.events.length === 0) break;
        wrote = true;
        for (const event of result.events) term.write(transcriptLine(event));
        if (result.next_seq === cursor) break;
        cursor = result.next_seq;
      }
      if (!wrote && !disposed) term.write("\u001b[2mNo recorded output for this session.\u001b[0m\r\n");
      finish();
    };

    const startLive = async () => {
      const early: { id: string; bytes: Uint8Array }[] = [];
      const earlyExit: { id: string; code: number | null }[] = [];
      cleanups.push(
        terminalApi.onData((id, bytes) => {
          if (terminalId === null) early.push({ id, bytes });
          else if (id === terminalId) term.write(bytes);
        }),
        terminalApi.onExit((id, code) => {
          if (terminalId === null) {
            earlyExit.push({ id, code });
            return;
          }
          if (id !== terminalId) return;
          term.write("\r\n\u001b[2m[session ended]\u001b[0m\r\n");
          finish();
        }),
      );
      const opened = await terminalApi.open(sessionId, openMode.current, term.cols, term.rows);
      if (disposed) {
        void terminalApi.close(opened.terminal_id);
        return;
      }
      terminalId = opened.terminal_id;
      setSlot(opened.slot_index);
      setOverflow(opened.slot_index === null ? opened.window_index : null);
      setPhase(opened.mode === "interactive" ? "interactive" : "live");
      for (const chunk of early) if (chunk.id === terminalId) term.write(chunk.bytes);
      if (earlyExit.some((entry) => entry.id === terminalId)) {
        term.write("\r\n\u001b[2m[session ended]\u001b[0m\r\n");
        finish();
      }
      const encoder = new TextEncoder();
      cleanups.push(
        term.onData((text) => {
          // Defence in depth: the host refuses writes to a read-only terminal as well.
          if (opened.mode === "interactive") void terminalApi.write(opened.terminal_id, encoder.encode(text)).catch(() => {});
        }).dispose,
        term.onResize(({ cols, rows }) => {
          void terminalApi.resize(opened.terminal_id, cols, rows).catch(() => {});
        }).dispose,
      );
    };

    void (async () => {
      try {
        const info = await terminalApi.info(sessionId).catch(() => null);
        if (disposed) return;
        if (info) {
          setSlot(info.slot_index);
          setOverflow(info.slot_index === null ? info.window_index : null);
          setAttachHint(info.attach_hint);
          // A window a human already holds reopens writable.
          if (info.mode === "interactive") openMode.current = "interactive";
        }
        if (info?.alive) await startLive();
        else await startTranscript();
      } catch (caught) {
        if (disposed) return;
        setError(toSpiritError(caught).message);
        try {
          await startTranscript();
        } catch {
          finish();
        }
      }
    })();

    return () => {
      disposed = true;
      for (const cleanup of cleanups.splice(0)) cleanup();
      if (terminalId) void terminalApi.close(terminalId);
      term.dispose();
    };
  }, [terminalApi, tail, project, sessionId, epoch]);

  if (!terminalApi) {
    return (
      <section className="nx-main" aria-label="Session terminal" data-testid="worker-terminal">
        <p className="nx-panel__empty">This connection cannot open an embedded terminal.</p>
      </section>
    );
  }

  const host = hosts.find((entry) => entry.id === selectedHostId) ?? null;
  const sshCommand = () => {
    const attach = attachHint ?? `stackspirit terminal attach ${sessionId} --readonly`;
    if (!host) return attach;
    const port = host.ssh.port !== 22 ? ` -p ${host.ssh.port}` : "";
    return `ssh -t${port} ${host.ssh.user}@${host.ssh.host} ${attach}`;
  };
  const handoff = async (action: "takeOver" | "resume" | "release") => {
    if (!terminalApi || busy) return;
    setBusy(true);
    setError(null);
    try {
      await terminalApi[action](sessionId);
      openMode.current = action === "release" ? "read_only" : "interactive";
      setReplay(false);
      setPhase("connecting");
      setEpoch((value) => value + 1);
    } catch (caught) {
      setError(toSpiritError(caught).message);
    } finally {
      setBusy(false);
    }
  };
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(sshCommand());
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setError("Copy is not available here.");
    }
  };

  const badge = executor
    ? [executor.provider ? executorProviderLabel(executor.provider) : null, harnessLabel(executor.harness), executor.display]
        .filter(Boolean)
        .join(" · ")
    : "Unknown executor";
  const status =
    phase === "interactive"
      ? "Interactive · You have control"
      : phase === "live"
        ? "Live · Read-only"
        : phase === "finished"
          ? "Finished"
          : "Connecting…";

  return (
    <section className="nx-main nx-wt" aria-label={`Terminal for ${jobId}`} data-testid="worker-terminal">
      <div className="nx-wt__bar">
        <button type="button" className="nx-wt__btn" onClick={onBack} data-testid="terminal-back">
          ← Back
        </button>
        <span className="nx-wt__title">{jobId}</span>
        <span className="nx-wt__sub">{project}</span>
        <span className="nx-wt__badge" data-testid="terminal-badge">
          {badge}
        </span>
        {slot !== null ? (
          <span className="nx-wt__pill" data-testid="terminal-slot">
            Slot #{slot}
          </span>
        ) : overflow ? (
          <span className="nx-wt__pill" data-testid="terminal-slot">
            Overflow #{overflow}
          </span>
        ) : null}
        <span
          className={`nx-wt__state ${phase === "live" || phase === "interactive" ? "nx-wt__state--live" : ""}`}
          role="status"
          data-testid="terminal-status"
        >
          {status}
        </span>
        {phase === "live" ? (
          <button
            type="button"
            className="nx-wt__btn"
            data-testid="terminal-takeover"
            disabled={busy}
            onClick={() => void handoff("takeOver")}
          >
            Take over in terminal
          </button>
        ) : null}
        {phase === "finished" && replay ? (
          <button
            type="button"
            className="nx-wt__btn"
            data-testid="terminal-resume"
            disabled={busy}
            onClick={() => void handoff("resume")}
          >
            Resume in terminal
          </button>
        ) : null}
        {phase === "interactive" ? (
          <button
            type="button"
            className="nx-wt__btn"
            data-testid="terminal-release"
            disabled={busy}
            onClick={() => void handoff("release")}
          >
            Release
          </button>
        ) : null}
        <button type="button" className="nx-wt__btn" onClick={() => void copy()} data-testid="terminal-copy-ssh">
          {copied ? "Copied" : "Copy SSH attach command"}
        </button>
      </div>
      {error ? (
        <p className="nx-wt__err" role="alert" data-testid="terminal-error">
          {error}
        </p>
      ) : null}
      <div ref={pane} className="nx-wt__pane" aria-label="Terminal output" data-testid="terminal-screen" />
    </section>
  );
}
