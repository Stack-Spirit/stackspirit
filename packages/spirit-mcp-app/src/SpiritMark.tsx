// The StackSpirit mark as inline SVG (design/brand/mark/icon-16.svg, hand-drawn 16 px grid), so the
// single-file bundle needs no network fetch. Pixel-grid art, one path per colour, crisp at 16/32 px.
const LAYERS: [string, string][] = [
  ["#0B3720", "M4 0h2v1h-2zM10 0h2v1h-2zM3 1h1v1h-1zM6 1h1v1h-1zM9 1h1v1h-1zM12 1h1v1h-1zM4 2h3v1h-3zM9 2h3v1h-3zM3 3h4v1h-4zM9 3h4v1h-4zM2 4h1v1h-1zM13 4h1v1h-1zM1 5h1v1h-1zM14 5h1v1h-1zM1 6h1v1h-1zM14 6h1v1h-1zM0 7h1v1h-1zM15 7h1v1h-1zM0 8h1v1h-1zM15 8h1v1h-1zM0 9h1v1h-1zM7 9h2v1h-2zM15 9h1v1h-1zM0 10h1v1h-1zM15 10h1v1h-1zM0 11h1v1h-1zM15 11h1v1h-1zM1 12h1v1h-1zM14 12h1v1h-1zM2 13h1v1h-1zM13 13h1v1h-1zM3 14h2v1h-2zM11 14h2v1h-2zM5 15h6v1h-6z"],
  ["#78C462", "M4 1h2v1h-2zM10 1h2v1h-2zM7 2h2v1h-2zM7 3h2v1h-2zM3 4h3v1h-3zM7 4h2v1h-2zM10 4h3v1h-3zM2 5h1v1h-1zM13 5h1v1h-1zM1 7h1v1h-1zM1 8h1v1h-1zM1 9h1v1h-1zM1 10h1v1h-1z"],
  ["#47A159", "M6 4h1v1h-1zM9 4h1v1h-1zM6 5h4v1h-4zM2 6h1v1h-1zM6 6h4v1h-4zM13 6h1v1h-1zM2 7h1v1h-1zM6 7h4v1h-4zM2 8h11v1h-11zM2 9h5v1h-5zM9 9h4v1h-4zM2 10h10v1h-10zM1 11h10v1h-10zM2 12h8v1h-8zM3 13h5v1h-5z"],
  ["#080C0B", "M3 5h2v1h-2zM10 5h2v1h-2zM3 6h3v1h-3zM10 6h3v1h-3zM3 7h3v1h-3zM10 7h3v1h-3z"],
  ["#F6F2E8", "M5 5h1v1h-1zM12 5h1v1h-1z"],
  ["#2A7C44", "M13 7h2v1h-2zM13 8h2v1h-2zM13 9h2v1h-2zM12 10h3v1h-3zM11 11h3v1h-3zM10 12h3v1h-3zM8 13h3v1h-3zM5 14h4v1h-4z"],
  ["#1A5B38", "M14 11h1v1h-1zM13 12h1v1h-1zM11 13h2v1h-2zM9 14h2v1h-2z"],
];

export function SpiritMark({ size = 22 }: { size?: number }) {
  return (
    <svg
      className="spirit-mark"
      data-testid="spirit-mark"
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 16 16"
      width={size}
      height={size}
      shapeRendering="crispEdges"
      role="img"
      aria-label="StackSpirit"
    >
      {LAYERS.map(([fill, d]) => (
        <path key={fill} fill={fill} d={d} />
      ))}
    </svg>
  );
}
