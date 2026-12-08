/**
 * Bundled brand marks for harnesses, famous CLIs and MCP servers.
 *
 * Official vector paths and brand colours come from the `simple-icons` package (named
 * imports, so only the icons used here are bundled). Everything is inline SVG: no external
 * URLs, no fetched or binary assets, so the icons render offline and never leak a request.
 * Brands that `simple-icons` does not ship (AWS, Azure, xAI, Playwright, Context7,
 * Antigravity) fall back to a simple stroke glyph in the brand colour.
 */
import {
  siBun,
  siClaude,
  siCursor,
  siDocker,
  siFlydotio,
  siGit,
  siGithub,
  siGooglecloud,
  siGooglegemini,
  siKubernetes,
  siNodedotjs,
  siOpencode,
  siPnpm,
  siPostgresql,
  siPython,
  siRailway,
  siRust,
  siStripe,
  siSupabase,
  siTerraform,
  siUv,
  siVercel,
} from "simple-icons";
import type { SimpleIcon } from "simple-icons";

// OpenAI mark, copied from simple-icons v13 (removed from later releases).
const OPENAI_PATH =
  "M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3913.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z";

// StackSpirit sprite (plugins/assets/icon.svg), downsampled 3x into a 34x42 grid (drawn at 0.5 scale) and merged
// into one path per colour so it stays small.
const SPRITE: ReadonlyArray<readonly [string, string]> = [
  ["#080C0B", "M9 10h3v1h-3zM23 10h3v1h-3zM8 11h3v1h-3zM21 11h4v1h-4zM7 12h7v1h-7zM21 12h7v1h-7zM7 13h7v1h-7zM21 13h7v1h-7zM8 14h5v1h-5zM21 14h6v1h-6zM10 15h1v1h-1z"],
  ["#0B3720", "M14 0h1v1h-1zM20 0h4v1h-4zM9 1h1v1h-1zM18 1h1v1h-1zM9 2h1v1h-1zM16 2h2v1h-2zM24 2h1v1h-1zM10 3h1v1h-1zM22 4h1v1h-1zM12 5h1v1h-1zM21 5h1v1h-1zM16 6h1v1h-1zM16 7h1v1h-1zM8 8h1v1h-1zM12 8h1v1h-1zM16 8h1v1h-1zM21 8h1v1h-1zM25 8h1v1h-1zM6 9h1v1h-1zM15 9h2v1h-2zM18 9h1v1h-1zM20 9h1v1h-1zM27 9h1v1h-1zM14 10h1v1h-1zM18 10h2v1h-2zM5 11h1v1h-1zM28 11h1v1h-1zM5 12h1v1h-1zM28 12h1v1h-1zM5 13h1v1h-1zM28 13h1v1h-1zM4 14h2v1h-2zM29 14h1v1h-1zM3 15h1v1h-1zM30 15h1v1h-1zM2 17h1v1h-1zM31 17h1v1h-1zM1 18h1v1h-1zM1 19h1v1h-1zM32 19h1v1h-1zM0 21h1v1h-1zM0 22h1v1h-1zM33 22h1v1h-1zM0 23h1v1h-1zM33 23h1v1h-1zM0 24h1v1h-1zM0 25h1v1h-1zM0 26h1v1h-1zM0 27h1v1h-1zM0 28h1v1h-1zM33 28h1v1h-1zM0 29h1v1h-1zM1 30h1v1h-1zM1 31h1v1h-1zM32 31h1v1h-1zM2 33h1v1h-1zM31 33h1v1h-1zM3 34h1v1h-1zM30 34h1v1h-1zM3 35h1v1h-1zM29 35h1v1h-1zM4 36h1v1h-1zM28 36h1v1h-1zM27 37h1v1h-1zM7 38h1v1h-1zM26 38h1v1h-1zM9 39h1v1h-1zM24 39h1v1h-1zM11 40h1v1h-1zM22 40h1v1h-1zM15 41h4v1h-4z"],
  ["#1A5B38", "M28 14h1v1h-1zM27 15h1v1h-1zM33 25h1v1h-1zM32 26h2v1h-2zM32 27h2v1h-2zM32 28h1v1h-1zM31 29h2v1h-2zM30 30h3v1h-3zM29 31h3v1h-3zM29 32h3v1h-3zM28 33h3v1h-3zM27 34h3v1h-3zM25 35h4v1h-4zM24 36h4v1h-4zM22 37h5v1h-5zM19 38h7v1h-7zM11 39h1v1h-1zM15 39h9v1h-9zM12 40h10v1h-10z"],
  ["#2A7C44", "M14 13h1v1h-1zM13 14h2v1h-2zM19 14h1v1h-1zM12 15h2v1h-2zM20 15h2v1h-2zM28 15h2v1h-2zM6 16h2v1h-2zM10 16h3v1h-3zM21 16h3v1h-3zM26 16h5v1h-5zM8 17h3v1h-3zM24 17h3v1h-3zM28 17h3v1h-3zM29 18h3v1h-3zM30 19h2v1h-2zM30 20h3v1h-3zM30 21h3v1h-3zM30 22h3v1h-3zM30 23h3v1h-3zM29 24h5v1h-5zM29 25h4v1h-4zM29 26h3v1h-3zM28 27h4v1h-4zM27 28h5v1h-5zM26 29h5v1h-5zM26 30h4v1h-4zM24 31h5v1h-5zM23 32h6v1h-6zM3 33h1v1h-1zM20 33h8v1h-8zM4 34h1v1h-1zM19 34h8v1h-8zM4 35h4v1h-4zM17 35h8v1h-8zM5 36h7v1h-7zM14 36h10v1h-10zM6 37h16v1h-16zM8 38h11v1h-11zM10 39h1v1h-1zM12 39h3v1h-3z"],
  ["#47A159", "M12 3h1v1h-1zM23 3h1v1h-1zM11 4h2v1h-2zM14 4h1v1h-1zM13 5h3v1h-3zM18 5h3v1h-3zM15 11h4v1h-4zM14 12h5v1h-5zM15 13h4v1h-4zM6 14h1v1h-1zM15 14h4v1h-4zM20 14h1v1h-1zM27 14h1v1h-1zM6 15h2v1h-2zM14 15h6v1h-6zM26 15h1v1h-1zM8 16h2v1h-2zM13 16h8v1h-8zM24 16h2v1h-2zM11 17h13v1h-13zM27 17h1v1h-1zM10 18h19v1h-19zM7 19h23v1h-23zM5 20h25v1h-25zM4 21h26v1h-26zM2 22h28v1h-28zM2 23h28v1h-28zM1 24h28v1h-28zM1 25h28v1h-28zM1 26h28v1h-28zM1 27h27v1h-27zM1 28h26v1h-26zM1 29h25v1h-25zM2 30h24v1h-24zM2 31h22v1h-22zM2 32h21v1h-21zM4 33h16v1h-16zM5 34h14v1h-14zM8 35h9v1h-9zM12 36h2v1h-2z"],
  ["#78C462", "M10 1h5v1h-5zM20 1h5v1h-5zM10 2h6v1h-6zM18 2h6v1h-6zM11 3h1v1h-1zM13 3h10v1h-10zM13 4h1v1h-1zM15 4h7v1h-7zM16 5h2v1h-2zM17 6h1v1h-1zM17 7h1v1h-1zM11 8h1v1h-1zM17 8h1v1h-1zM24 8h1v1h-1zM8 9h6v1h-6zM17 9h1v1h-1zM22 9h5v1h-5zM7 10h2v1h-2zM12 10h2v1h-2zM15 10h3v1h-3zM20 10h3v1h-3zM26 10h2v1h-2zM6 11h2v1h-2zM13 11h2v1h-2zM19 11h2v1h-2zM27 11h1v1h-1zM6 12h1v1h-1zM19 12h2v1h-2zM6 13h1v1h-1zM19 13h2v1h-2zM7 14h1v1h-1zM4 15h2v1h-2zM8 15h2v1h-2zM11 15h1v1h-1zM22 15h4v1h-4zM3 16h3v1h-3zM3 17h1v1h-1zM6 17h2v1h-2zM2 18h1v1h-1zM4 18h6v1h-6zM2 19h5v1h-5zM1 20h4v1h-4zM1 21h3v1h-3zM1 22h1v1h-1zM1 23h1v1h-1z"],
  ["#C4E9A0", "M10 0h4v1h-4zM15 1h1v1h-1zM19 1h1v1h-1zM9 8h2v1h-2zM22 8h2v1h-2zM7 9h1v1h-1zM21 9h1v1h-1zM6 10h1v1h-1zM4 17h2v1h-2zM3 18h1v1h-1z"],
  ["#F6F2E8", "M11 11h2v1h-2zM25 11h2v1h-2z"],
];

interface Mark {
  /** Tile colour. */
  bg: string;
  /** Official filled brand path in a 24x24 box (drawn in the ink colour). */
  brand?: string;
  /** Fallback stroke glyph, drawn in a 24x24 box (ink colour). */
  glyph?: string;
  /** Multi-colour sprite instead of a single-ink glyph. */
  sprite?: boolean;
}

function si(icon: SimpleIcon, bg?: string): Mark {
  return { bg: bg ?? `#${icon.hex}`, brand: icon.path };
}

const HARNESS_MARKS: Record<string, Mark> = {
  opencode: si(siOpencode, "#211e1e"),
  "claude-code": si(siClaude),
  codex: { bg: "#10a37f", brand: OPENAI_PATH },
  "cursor-cli": si(siCursor, "#14120b"),
  antigravity: { bg: "#4285f4", glyph: "M12 5l7 13M12 5L5 18M8.5 14h7" },
  "gemini-cli": si(siGooglegemini),
  "grok-build": { bg: "#000000", glyph: "M5 5l14 14M19 5L5 19" },
  stackspirit: { bg: "#0b3720", sprite: true },
};

const CLI_MARKS: Record<string, Mark> = {
  gh: si(siGithub),
  git: si(siGit),
  docker: si(siDocker),
  supabase: si(siSupabase),
  stripe: si(siStripe),
  vercel: si(siVercel, "#000000"),
  aws: { bg: "#ff9900", glyph: "M5 10l2 6 2-6M11 16l2-6 2 6M5 19c4 2 10 2 14 0M17 17l2 2" },
  gcloud: si(siGooglecloud),
  fly: si(siFlydotio),
  kubectl: si(siKubernetes),
  railway: si(siRailway, "#0b0d0e"),
  az: { bg: "#0078d4", glyph: "M4 19L10 5h4l-4 8 7 1zM13 14l7 5H9" },
  terraform: si(siTerraform),
  pnpm: si(siPnpm),
  uv: si(siUv),
  node: si(siNodedotjs),
  cargo: si(siRust, "#000000"),
  bun: si(siBun),
  python3: si(siPython),
};

const MCP_MARKS: Record<string, Mark> = {
  mcp: { bg: "#475569", glyph: "M5 12a4 4 0 0 1 4-4h2M19 12a4 4 0 0 1-4 4h-2M9 12h6M7 4v4M17 16v4" },
  "mcp-stackspirit": { bg: "#0b3720", sprite: true },
  "mcp-github": si(siGithub),
  "mcp-filesystem": { bg: "#f59e0b", glyph: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" },
  "mcp-postgres": si(siPostgresql),
  "mcp-supabase": si(siSupabase),
  "mcp-stripe": si(siStripe),
  "mcp-browser": { bg: "#2ead33", glyph: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" },
  "mcp-context7": { bg: "#059669", glyph: "M9 7l-5 5 5 5M15 7l5 5-5 5" },
};

const ALIASES: Record<string, string> = {
  cursor: "cursor-cli",
  gcloud: "gcloud",
  python: "python3",
  kubernetes: "kubectl",
  github: "gh",
  "github-cli": "gh",
};

const ALL_MARKS: Record<string, Mark> = { ...HARNESS_MARKS, ...CLI_MARKS, ...MCP_MARKS };

/** Every id that has a bundled brand mark. */
export const BRAND_ICON_IDS: readonly string[] = Object.keys(ALL_MARKS);
export const HARNESS_ICON_IDS: readonly string[] = Object.keys(HARNESS_MARKS);
export const CLI_ICON_IDS: readonly string[] = Object.keys(CLI_MARKS);
export const MCP_ICON_IDS: readonly string[] = Object.keys(MCP_MARKS);

/** True when `id` (or its alias) has a bundled mark. */
export function hasBrandIcon(id: string): boolean {
  return (ALIASES[id] ?? id) in ALL_MARKS;
}

function isLight(hex: string): boolean {
  const n = Number.parseInt(hex.slice(1), 16);
  const lum = 0.299 * (n >> 16) + 0.587 * ((n >> 8) & 255) + 0.114 * (n & 255);
  return lum > 186;
}

interface BrandIconProps {
  id: string;
  name: string;
  size?: number;
}

/**
 * A bundled brand icon. Unknown ids (custom harnesses, unlisted CLIs/MCP servers) get a
 * neutral monogram tile with `data-icon="custom"`.
 */
export function BrandIcon({ id, name, size = 28 }: BrandIconProps) {
  const key = ALIASES[id] ?? id;
  const mark = ALL_MARKS[key];
  const ink = mark && isLight(mark.bg) ? "#1a1a1a" : "#fff";
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      role="img"
      aria-label={`${name} icon`}
      data-testid={`harness-icon-${id}`}
      data-icon={mark ? key : "custom"}
      style={{ flex: "none" }}
    >
      <rect width={24} height={24} rx={6} fill={mark?.bg ?? "#6b7280"} />
      {mark ? (
        mark.sprite ? (
          <g transform="translate(3.5 1.5) scale(0.5)">
            {SPRITE.map(([fill, d]) => (
              <path key={fill} d={d} fill={fill} />
            ))}
          </g>
        ) : mark.brand ? (
          <g transform="translate(4 4) scale(0.667)">
            <path d={mark.brand} fill={ink} />
          </g>
        ) : (
          <g transform="translate(3.6 3.6) scale(0.7)">
            <path
              d={mark.glyph}
              fill="none"
              stroke={ink}
              strokeWidth={1.8}
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </g>
        )
      ) : (
        <text x={12} y={16} textAnchor="middle" fontSize={11} fontWeight={700} fill="#fff">
          {(name.trim()[0] ?? "?").toUpperCase()}
        </text>
      )}
    </svg>
  );
}

/** Small This Mac / Server machine glyphs for the connection badges. */
export function MachineIcon({ kind }: { kind: "local" | "remote" }) {
  return (
    <svg
      width={12}
      height={12}
      viewBox="0 0 24 24"
      aria-hidden="true"
      data-machine-icon={kind}
      fill="none"
      stroke="currentColor"
      strokeWidth={2}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {kind === "local" ? (
        <path d="M4 5h16v11H4zM8 20h8M12 16v4" />
      ) : (
        <path d="M4 4h16v6H4zM4 14h16v6H4zM8 7h.01M8 17h.01" />
      )}
    </svg>
  );
}
