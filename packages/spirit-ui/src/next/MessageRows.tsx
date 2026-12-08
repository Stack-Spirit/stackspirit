import { useState, type CSSProperties } from "react";

import type { ChatToolActivity, ChatToolStatus } from "../bridge/wire";

/**
 * Transcript column measure (DeepSeek Harness `--dsh-chat-content-width`): 748px, centred on
 * the same axis as the composer card, which is this width + 32px. `theme.css` defines the
 * variable on `.nx-chat`; the fallback keeps the column right outside that scope.
 */
export const CHAT_CONTENT_WIDTH_PX = 748;
export const TRANSCRIPT_COLUMN_STYLE: CSSProperties = {
  width: `min(100%, var(--nx-chat-content-width, ${CHAT_CONTENT_WIDTH_PX}px))`,
  margin: "0 auto",
};

/**
 * User turns are bubbles aligned right (owner decision 2026-12-02, audit row 9): a rounded
 * 12px box on a Meadow accent-soft surface, at most ~72% of the transcript column. Assistant
 * turns stay unboxed on the left.
 */
export const USER_BUBBLE_STYLE: CSSProperties = {
  justifySelf: "end",
  maxWidth: `min(calc(var(--nx-chat-content-width, ${CHAT_CONTENT_WIDTH_PX}px) * 0.702), 82%)`,
  padding: "10px 16px",
  border: "0",
  borderRadius: 20,
  background: "var(--nx-accent-soft, var(--nx-raised))",
  color: "var(--nx-text, inherit)",
  fontSize: 14,
  lineHeight: "22px",
  textAlign: "left",
  overflowWrap: "anywhere",
};

export const TOOL_STATUS_LABEL: Record<ChatToolStatus, string> = {
  pending: "waiting",
  running: "running",
  completed: "done",
  error: "failed",
};

const ROW_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: 8,
  width: "100%",
  minHeight: 24,
  padding: "0 4px",
  border: 0,
  background: "none",
  font: "inherit",
  color: "inherit",
  textAlign: "left",
  cursor: "pointer",
};

const BODY_STYLE: CSSProperties = {
  margin: "2px 0 4px 22px",
  fontSize: 12,
  lineHeight: "18px",
  overflowWrap: "anywhere",
  whiteSpace: "pre-wrap",
};

function ToolRow({ tool, panelId }: { tool: ChatToolActivity; panelId: string }) {
  const [open, setOpen] = useState(false);
  const status = TOOL_STATUS_LABEL[tool.status];
  return (
    <li
      className={`nx-tool nx-tool--${tool.status}`}
      data-testid="tool-row"
      data-status={tool.status}
      style={{ display: "block", padding: 0 }}
    >
      <button
        type="button"
        className="ui-focusable"
        style={ROW_STYLE}
        aria-expanded={open}
        aria-controls={panelId}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="nx-tool__dot" aria-hidden="true" />
        <span className="nx-tool__name">{tool.name}</span>
        {tool.summary ? <span className="nx-tool__summary">{tool.summary}</span> : null}
        <span className="nx-tool__status">{status}</span>
      </button>
      {open ? (
        <div id={panelId} style={BODY_STYLE} data-testid="tool-detail">
          <div>
            <strong>{tool.name}</strong> · {status}
          </div>
          {tool.summary ? <code>{tool.summary}</code> : null}
        </div>
      ) : null}
    </li>
  );
}

/** One-line tool rows with a status glyph; each expands to its details. */
export function ToolActivity({ tools, id }: { tools: ChatToolActivity[]; id?: string }) {
  return (
    <ul id={id} className="nx-tools" aria-label="Tool activity" data-testid="tool-activity" style={{ gap: 4 }}>
      {tools.map((tool) => (
        <ToolRow key={tool.id} tool={tool} panelId={`${id ?? "tools"}-${tool.id}`} />
      ))}
    </ul>
  );
}
