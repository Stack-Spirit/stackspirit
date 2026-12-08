import type { KeyboardEvent, ReactNode } from "react";

import { useShellUi } from "./shellUi";

// One thin full-width bar (CSS lives in theme.css; packaged Tauri CSP drops runtime style elements).
// Left: title, host and one calm status indicator on a single line. Right: actions, then the
// panel toggle as the very last control. A slim note strip appears only for errors/explanations.

/** The button that slides the details panel in from the right, or closes it. */
export function PanelToggle() {
  const open = useShellUi((state) => state.panel !== null);
  const toggle = useShellUi((state) => state.togglePanel);
  return (
    <button
      type="button"
      className="nx-icon-btn nx-panel-toggle"
      aria-label={open ? "Hide details panel" : "Show details panel"}
      aria-pressed={open}
      title={open ? "Hide details" : "Show details"}
      onClick={toggle}
      data-testid="panel-toggle"
    >
      <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
        <rect x="2" y="3" width="14" height="12" rx="2.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <rect x="10.5" y="3.75" width="4.75" height="10.5" rx="1.5" fill="currentColor" opacity={open ? 0.9 : 0.25} />
      </svg>
    </button>
  );
}

export function PageHeader({
  title,
  sub,
  host,
  children,
  actions,
  note,
}: {
  title: string;
  sub?: string;
  /** Host control, inline beside the title. */
  host?: ReactNode;
  /** One compact status indicator, inline after the title and host. */
  children?: ReactNode;
  /** Buttons before the panel toggle. */
  actions?: ReactNode;
  /** Slim single-line strip under the bar, only for errors or an unavailable-takeover explanation. */
  note?: ReactNode;
}) {
  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const items = [
      ...event.currentTarget.querySelectorAll<HTMLElement>(
        "button:not([disabled]), [href], input:not([disabled])",
      ),
    ];
    if (items.length === 0) return;
    const index = items.indexOf(document.activeElement as HTMLElement);
    let next: number | null = null;
    if (event.key === "ArrowRight") next = (index + 1) % items.length;
    else if (event.key === "ArrowLeft") next = index <= 0 ? items.length - 1 : index - 1;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = items.length - 1;
    if (next !== null) {
      event.preventDefault();
      items[next]?.focus();
    }
  };

  return (
    <header className="nx-chat-head nx-chat-head--bar">
      <div className="nx-chat-head__bar" role="toolbar" aria-label={`${title} actions`} onKeyDown={onKeyDown}>
        <div className="nx-chat-head__lead">
          <h1 className="nx-chat-head__title">{title}</h1>
          {host || sub ? (
            <div className="nx-chat-head__subrow">
              {host}
              {sub ? <span className="nx-chat-head__sub">{sub}</span> : null}
            </div>
          ) : null}
        </div>
        {children ? <div className="nx-chat-head__chips">{children}</div> : null}
        <div className="nx-chat-head__actions">
          {actions}
          <PanelToggle />
        </div>
      </div>
      {note ? (
        <div className="nx-chat-head__note" data-testid="chat-head-note">
          {note}
        </div>
      ) : null}
    </header>
  );
}
