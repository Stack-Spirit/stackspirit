import { cloneElement, type ReactElement } from "react";

export type FocusOffset = "compact" | "standalone";

/** Class for any element that should show the shared 2px focus ring. */
export function focusRingProps(offset: FocusOffset = "compact") {
  return { className: "ui-focusable", "data-offset": offset } as const;
}

/**
 * Applies the one shared focus ring to its single child. `compact` (default) draws the ring flush
 * on chips and rows; `standalone` adds a 2px gap for buttons and inputs.
 */
export function FocusRing({
  offset = "compact",
  children,
}: {
  offset?: FocusOffset;
  children: ReactElement<{ className?: string }>;
}) {
  const existing = children.props.className;
  return cloneElement(children, {
    className: existing ? `${existing} ui-focus-ring` : "ui-focus-ring",
    "data-offset": offset,
  } as { className: string });
}
