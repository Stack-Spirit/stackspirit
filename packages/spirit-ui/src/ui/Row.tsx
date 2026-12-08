import type { HTMLAttributes, KeyboardEvent, ReactNode } from "react";

export interface RowProps extends Omit<HTMLAttributes<HTMLDivElement>, "title" | "onSelect"> {
  title: ReactNode;
  /** Second line (for example a wait reason). */
  detail?: ReactNode;
  /** Right-aligned meta column. */
  meta?: ReactNode;
  /** Fixed height: 1 line (default) or 2; text beyond that is clamped. */
  lines?: 1 | 2;
  selected?: boolean;
  /** Makes the row interactive (Enter/Space). */
  onSelect?: () => void;
}

/** Fixed-height row with a clamped text body and a right-aligned meta column. */
export function Row({ title, detail, meta, lines = 1, selected = false, onSelect, className, onKeyDown, onClick, ...rest }: RowProps) {
  const interactive = onSelect !== undefined;
  const handleKey = (event: KeyboardEvent<HTMLDivElement>) => {
    onKeyDown?.(event);
    if (interactive && !event.defaultPrevented && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      onSelect();
    }
  };
  return (
    <div
      {...rest}
      role={interactive ? "button" : rest.role}
      tabIndex={interactive ? 0 : rest.tabIndex}
      aria-current={selected ? "true" : undefined}
      data-selected={selected || undefined}
      data-lines={lines}
      className={`ui-row ui-focusable${className ? ` ${className}` : ""}`}
      onKeyDown={handleKey}
      onClick={(event) => {
        onClick?.(event);
        if (interactive) onSelect();
      }}
    >
      <div className="ui-row__body">
        <div>{title}</div>
        {detail !== undefined ? <div className="ui-row__detail">{detail}</div> : null}
      </div>
      {meta !== undefined ? <div className="ui-row__meta">{meta}</div> : null}
    </div>
  );
}
