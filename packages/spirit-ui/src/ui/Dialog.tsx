import { useEffect, useId, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";

const FOCUSABLE =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Open dialogs, oldest first. Only the last one reacts to Esc and Tab. */
const stack: symbol[] = [];

export interface DialogProps {
  open: boolean;
  /** Esc, the close button and a backdrop click all call this; it returns to the parent layer. */
  onClose: () => void;
  title: ReactNode;
  description?: ReactNode;
  /** Fixed content under the header (a search field); never inside the scroll region. */
  toolbar?: ReactNode;
  /** The one scroll region of the dialog, if any. */
  children: ReactNode;
  footer?: ReactNode;
  "data-testid"?: string;
  /** Focus target on open; defaults to the first focusable control. */
  initialFocus?: () => HTMLElement | null;
}

/**
 * A layered popup. A dialog opened from another dialog sits above it; Esc closes only the
 * topmost layer (the layer below, including the Settings modal, never sees the key), and
 * focus returns to the control that opened it. The dialog owns no scroll region of its
 * own: put one `ScrollRegion` in `children` so layers never stack scrollbars.
 */
export function Dialog({
  open,
  onClose,
  title,
  description,
  toolbar,
  children,
  footer,
  initialFocus,
  ...rest
}: DialogProps) {
  const titleId = useId();
  const descId = useId();
  const ref = useRef<HTMLDivElement>(null);
  const closeRef = useRef(onClose);
  const initialRef = useRef(initialFocus);

  useEffect(() => {
    closeRef.current = onClose;
    initialRef.current = initialFocus;
  });

  useEffect(() => {
    if (!open) return;
    const id = Symbol("dialog");
    stack.push(id);
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const container = ref.current;
    const items = () =>
      container ? Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE)) : [];
    (initialRef.current?.() ?? items()[0] ?? container)?.focus();

    function onKeyDown(event: KeyboardEvent) {
      if (stack[stack.length - 1] !== id) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeRef.current();
        return;
      }
      if (event.key !== "Tab" || !container) return;
      const list = items();
      event.stopPropagation();
      const first = list[0];
      const last = list[list.length - 1];
      if (!first || !last) {
        event.preventDefault();
        container.focus();
      } else if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    }

    // Capture on window so the layer below (and the Settings modal) never sees the key.
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      const at = stack.indexOf(id);
      if (at >= 0) stack.splice(at, 1);
      previous?.focus();
    };
  }, [open]);

  if (!open) return null;

  return createPortal(
    <div
      className="ui-dialog-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description ? descId : undefined}
        className="ui-dialog"
        tabIndex={-1}
        data-testid={rest["data-testid"]}
      >
        <header className="ui-dialog__head">
          <div className="ui-dialog__titles">
            <h3 id={titleId} className="ui-dialog__title">
              {title}
            </h3>
            {description ? (
              <p id={descId} className="ui-dialog__desc">
                {description}
              </p>
            ) : null}
          </div>
          <button type="button" className="ui-dialog__close" aria-label="Close" onClick={onClose}>
            <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
              <path d="m4 4 8 8M12 4l-8 8" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
            </svg>
          </button>
        </header>
        {toolbar ? <div className="ui-dialog__toolbar">{toolbar}</div> : null}
        <div className="ui-dialog__body">{children}</div>
        {footer ? <footer className="ui-dialog__foot">{footer}</footer> : null}
      </div>
    </div>,
    document.body,
  );
}
