import { useEffect, useRef, useState, type ReactNode } from "react";

/** Crisp 16px stroke icons shared by every chat message surface (currentColor, no fills). */
function Icon({ children, size = 14 }: { children: ReactNode; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      {children}
    </svg>
  );
}

const STROKE = {
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.4,
  strokeLinecap: "round",
  strokeLinejoin: "round",
} as const;

export function CopyIcon() {
  return (
    <Icon>
      <rect x="5" y="5" width="8" height="8" rx="1.5" {...STROKE} />
      <path d="M3 10.5V4A1.5 1.5 0 0 1 4.5 2.5H11" {...STROKE} />
    </Icon>
  );
}

export function CheckIcon() {
  return (
    <Icon>
      <path d="M3.5 8.5l3 3 6-7" {...STROKE} strokeWidth={1.6} />
    </Icon>
  );
}

export function RetryIcon() {
  return (
    <Icon>
      <path d="M13 8a5 5 0 1 1-1.6-3.7M13 2.5v3h-3" {...STROKE} />
    </Icon>
  );
}

export function ChevronIcon({ open }: { open: boolean }) {
  return (
    <Icon size={12}>
      <path d={open ? "M4 6l4 4 4-4" : "M6 4l4 4-4 4"} {...STROKE} />
    </Icon>
  );
}

export function FileIcon() {
  return (
    <Icon>
      <path d="M4 2.5h5l3 3v8H4z M9 2.5v3h3" {...STROKE} />
    </Icon>
  );
}

export function TerminalIcon() {
  return (
    <Icon>
      <rect x="2" y="3" width="12" height="10" rx="1.5" {...STROKE} />
      <path d="M5 7l2 1.5L5 10M8.5 10.5H11" {...STROKE} />
    </Icon>
  );
}

export function ThinkingIcon() {
  return (
    <Icon>
      <path d="M8 2.5a4 4 0 0 0-2 7.5v1.5h4V10a4 4 0 0 0-2-7.5zM6.5 13.5h3" {...STROKE} />
    </Icon>
  );
}

export function TokenIcon() {
  return (
    <Icon>
      <ellipse cx="8" cy="4" rx="5" ry="2" {...STROKE} strokeWidth={1.3} />
      <path d="M3 4v8c0 1.1 2.2 2 5 2s5-.9 5-2V4M3 8c0 1.1 2.2 2 5 2s5-.9 5-2" {...STROKE} strokeWidth={1.3} />
    </Icon>
  );
}

/** Copy-to-clipboard with a short "copied" confirmation. */
export function useCopy(getText: () => string) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(
    () => () => {
      if (timer.current) clearTimeout(timer.current);
    },
    [],
  );
  async function copy() {
    try {
      await navigator.clipboard?.writeText(getText());
    } catch {
      return;
    }
    setCopied(true);
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1800);
  }
  return { copied, copy };
}

/** Text Copy button with a check + "Copied" confirmation (answer footer, code-block header). */
export function CopyButton({
  getText,
  className,
  label,
  testId,
}: {
  getText: () => string;
  className: string;
  label: string;
  testId?: string;
}) {
  const { copied, copy } = useCopy(getText);
  return (
    <button
      type="button"
      className={className}
      onClick={() => void copy()}
      aria-label={copied ? "Copied" : label}
      title={copied ? "Copied" : "Copy"}
      data-testid={testId}
    >
      {copied ? <CheckIcon /> : <CopyIcon />}
      <span>{copied ? "Copied" : "Copy"}</span>
    </button>
  );
}
