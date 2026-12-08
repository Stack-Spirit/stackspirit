import { useEffect, useRef, useState } from "react";

import { toSpiritError } from "../bridge/errors";
import type { SpiritBridge } from "../bridge/SpiritBridge";
import { REMOTE_MCP_URL, type McpMode } from "./CliMcpConnectPanel";
import { BrandIcon } from "./HarnessIcons";

/**
 * The one universal StackSpirit MCP snippet: standard `mcpServers` JSON that works in
 * any MCP client. Local runs `stackspirit mcp`; Account OAuth points at the hosted
 * endpoint and each client signs in itself. Never contains a token.
 */
export function universalConfig(mode: McpMode): string {
  return JSON.stringify(
    {
      mcpServers: {
        stackspirit:
          mode === "local"
            ? { command: "stackspirit", args: ["mcp"] }
            : { url: REMOTE_MCP_URL },
      },
    },
    null,
    2,
  );
}

export const CONNECT_CHAT_PROMPT =
  "Set up the StackSpirit MCP server in my harnesses. Use the universal config shown in Settings → Connect to StackSpirit. Never print any token.";

export const STACKSPIRIT_CLI_INSTALL = "npm install -g stackspirit";

export interface ConnectStackSpiritPanelProps {
  bridge: SpiritBridge;
  onOpenChat?: (prompt: string) => void;
}

/**
 * Settings → Connect to StackSpirit. Points external harnesses at StackSpirit's own MCP
 * server and installs/verifies the `stackspirit` CLI. Copy-only configs hold no token.
 */
export function ConnectStackSpiritPanel({
  bridge,
  onOpenChat,
}: ConnectStackSpiritPanelProps) {
  const [mode, setMode] = useState<McpMode>("local");
  const [copied, setCopied] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [cli, setCli] = useState<"unknown" | "checking" | "found" | "missing">(
    "unknown",
  );
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  async function copy(text: string, label: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(label);
      setMessage(null);
    } catch {
      setMessage("This window cannot copy to the clipboard.");
    }
  }

  async function verifyCli() {
    if (!bridge.scanClis) return;
    setCli("checking");
    try {
      const report = await bridge.scanClis("local");
      if (!alive.current) return;
      const entry = report.clis.find((c) => c.id === "stackspirit");
      setCli(entry?.installed ? "found" : "missing");
    } catch (caught) {
      if (!alive.current) return;
      setCli("unknown");
      setMessage(`Could not verify: ${toSpiritError(caught).message}`);
    }
  }

  return (
    <div className="nx-settings-section" data-testid="settings-connect-panel">
      <header className="nx-settings-section__head">
        <h3>Connect to StackSpirit</h3>
        <p>
          One config lets any harness use StackSpirit, plus the{" "}
          <code>stackspirit</code> CLI check. This is separate from your own
          CLIs and MCPs.
        </p>
      </header>

      <section
        className="nx-settings__card"
        aria-labelledby="connect-mcp-heading"
      >
        <h4 id="connect-mcp-heading">
          <BrandIcon id="stackspirit" name="StackSpirit" size={20} />{" "}
          StackSpirit MCP
        </h4>
        <div
          className="nx-segment"
          role="group"
          aria-label="StackSpirit MCP mode"
        >
          <button
            type="button"
            aria-pressed={mode === "local"}
            onClick={() => setMode("local")}
            data-testid="mcp-mode-local"
          >
            Local (stdio)
          </button>
          <button
            type="button"
            aria-pressed={mode === "remote"}
            onClick={() => setMode("remote")}
            data-testid="mcp-mode-remote"
          >
            Account OAuth
          </button>
        </div>
        <p className="nx-tools__sub">
          {mode === "local" ? (
            <>
              Runs <code>stackspirit mcp</code> on the machine; no account
              needed.
            </>
          ) : (
            <>
              Hosted at <code>{REMOTE_MCP_URL}</code>; each client signs in
              itself.
            </>
          )}
        </p>
        <pre
          className="nx-tools__snippet"
          data-testid="connect-config"
          tabIndex={0}
        >
          {universalConfig(mode)}
        </pre>
        <div className="nx-tools__foot">
          <button
            type="button"
            className="nx-btn nx-btn--sm"
            onClick={() => void copy(universalConfig(mode), "config")}
            data-testid="copy-config"
          >
            {copied === "config" ? "Copied" : "Copy config"}
          </button>
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            disabled={!onOpenChat}
            onClick={() => onOpenChat?.(CONNECT_CHAT_PROMPT)}
            data-testid="connect-ask-chat"
          >
            Ask Chat to set it up
          </button>
        </div>
        <p className="nx-form__hint">
          Paste it into any harness's MCP settings. No token is in this config.
        </p>
      </section>

      <section
        className="nx-settings__card"
        aria-labelledby="connect-cli-heading"
      >
        <h4 id="connect-cli-heading">StackSpirit CLI</h4>
        <p>Install it, then verify it is on this Mac.</p>
        <div className="nx-tools__row">
          <code className="nx-tools__code">{STACKSPIRIT_CLI_INSTALL}</code>
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            onClick={() => void copy(STACKSPIRIT_CLI_INSTALL, "cli")}
          >
            {copied === "cli" ? "Copied" : "Copy"}
          </button>
          <button
            type="button"
            className="nx-btn nx-btn--sm"
            disabled={!bridge.scanClis || cli === "checking"}
            onClick={() => void verifyCli()}
            data-testid="verify-cli"
          >
            {cli === "checking" ? "Checking…" : "Verify"}
          </button>
          {cli === "found" ? (
            <span className="nx-tool-pill nx-tool-pill--ok">Installed</span>
          ) : null}
          {cli === "missing" ? (
            <span
              className="nx-tool-pill nx-tool-pill--muted"
              data-testid="cli-missing"
            >
              Not detected
            </span>
          ) : null}
        </div>
        {cli === "missing" && onOpenChat ? (
          <button
            type="button"
            className="nx-btn nx-btn--quiet nx-btn--sm"
            onClick={() =>
              onOpenChat(
                `Install the stackspirit CLI on this Mac with \`${STACKSPIRIT_CLI_INSTALL}\` and verify it runs.`,
              )
            }
          >
            Set up in Chat
          </button>
        ) : null}
      </section>

      {message ? (
        <p className="nx-form__hint" role="status">
          {message}
        </p>
      ) : null}
    </div>
  );
}
