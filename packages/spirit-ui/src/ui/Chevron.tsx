/** Down chevron used by Seat; MenuItem uses the right-pointing variant. */
export function Chevron({ className, direction = "down" }: { className: string; direction?: "down" | "right" }) {
  return (
    <svg className={className} viewBox="0 0 16 16" aria-hidden="true" focusable="false" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round">
      <path d={direction === "down" ? "M4 6l4 4 4-4" : "M6 4l4 4-4 4"} />
    </svg>
  );
}
