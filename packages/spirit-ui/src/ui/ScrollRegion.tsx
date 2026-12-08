import { useCallback, useLayoutEffect, useRef, useState, type CSSProperties, type HTMLAttributes, type Ref } from "react";

export interface ScrollRegionProps extends HTMLAttributes<HTMLDivElement> {
  /** CSS max-height of the bounded region (e.g. "320px"). */
  maxHeight?: string;
  /** Show a fade on the edges that have more content. Default true. */
  fade?: boolean;
  /** Make the region keyboard-focusable so it can be scrolled with arrow keys. Default true. */
  focusable?: boolean;
  ref?: Ref<HTMLDivElement>;
}

/** A bounded scroll viewport with an edge fade; sticky headings inside stick to its top. */
export function ScrollRegion({
  maxHeight,
  fade = true,
  focusable = true,
  className,
  style,
  onScroll,
  children,
  ref,
  ...rest
}: ScrollRegionProps) {
  const el = useRef<HTMLDivElement | null>(null);
  const [edges, setEdges] = useState({ top: false, bottom: false });

  const measure = useCallback(() => {
    const node = el.current;
    if (!node || !fade) return;
    const top = node.scrollTop > 0;
    const bottom = node.scrollTop + node.clientHeight < node.scrollHeight - 1;
    setEdges((prev) => (prev.top === top && prev.bottom === bottom ? prev : { top, bottom }));
  }, [fade]);

  useLayoutEffect(() => {
    measure();
    const node = el.current;
    if (!node || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [measure]);

  const setRef = (node: HTMLDivElement | null) => {
    el.current = node;
    if (typeof ref === "function") ref(node);
    else if (ref) ref.current = node;
  };

  const merged = maxHeight ? ({ ...style, "--ui-scroll-max-h": maxHeight } as CSSProperties) : style;
  return (
    <div
      {...rest}
      ref={setRef}
      className={className ? `ui-scroll ${className}` : "ui-scroll"}
      style={merged}
      tabIndex={focusable ? 0 : rest.tabIndex}
      data-fade-top={fade ? String(edges.top) : undefined}
      data-fade-bottom={fade ? String(edges.bottom) : undefined}
      onScroll={(event) => {
        measure();
        onScroll?.(event);
      }}
    >
      {children}
    </div>
  );
}
