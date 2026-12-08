import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef } from "react";

import type { TerminalBridge } from "../bridge/SpiritBridge";
import { MEADOW_TERMINAL_THEME } from "./WorkerTerminalView";

interface HarnessLoginTerminalProps {
  terminal: TerminalBridge;
  terminalId: string;
  /** Called exactly once when the login process ends (or the owner closes it: `null`). */
  onExit: (code: number | null) => void;
  /** Gives the host a chance to size the PTY before the first byte. */
  label: string;
}

/**
 * The embedded terminal that runs a harness's own login (`opencode auth login`,
 * `claude auth login`, ...) on the chosen target. Keystrokes, OAuth device codes and
 * pasted keys go straight to the PTY; this component never reads or stores them.
 */
export function HarnessLoginTerminal({
  terminal,
  terminalId,
  onExit,
  label,
}: HarnessLoginTerminalProps) {
  const pane = useRef<HTMLDivElement | null>(null);
  const exited = useRef(false);
  const onExitRef = useRef(onExit);
  useEffect(() => {
    onExitRef.current = onExit;
  }, [onExit]);

  useEffect(() => {
    const host = pane.current;
    if (!host) return;
    exited.current = false;
    const term = new Terminal({
      fontSize: 13,
      cursorBlink: true,
      scrollback: 5000,
      allowProposedApi: true,
      theme: MEADOW_TERMINAL_THEME,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new WebLinksAddon());
    term.open(host);
    try {
      fit.fit();
    } catch {
      // jsdom has no layout.
    }
    const encoder = new TextEncoder();
    const cleanups = [
      terminal.onData((id, bytes) => {
        if (id === terminalId) term.write(bytes);
      }),
      terminal.onExit((id, code) => {
        if (id !== terminalId || exited.current) return;
        exited.current = true;
        term.write(
          `\r\n\u001b[2m[sign-in ${code === 0 ? "finished" : `ended${code === null ? "" : ` with status ${code}`}`}]\u001b[0m\r\n`,
        );
        onExitRef.current(code);
      }),
      term.onData((text) => {
        void terminal.write(terminalId, encoder.encode(text)).catch(() => {});
      }).dispose,
      term.onResize(({ cols, rows }) => {
        void terminal.resize(terminalId, cols, rows).catch(() => {});
      }).dispose,
    ];
    return () => {
      for (const cleanup of cleanups) cleanup();
      void terminal.close(terminalId);
      term.dispose();
      // Closing before the process reported back must not leave the panel waiting.
      if (!exited.current) {
        exited.current = true;
        onExitRef.current(null);
      }
    };
  }, [terminal, terminalId]);

  return (
    <div
      ref={pane}
      className="nx-login-term"
      role="group"
      aria-label={label}
      data-testid="harness-login-terminal"
      style={{ height: 260, background: "#0d120f", padding: "8px 0 0 12px", overflow: "hidden" }}
    />
  );
}
