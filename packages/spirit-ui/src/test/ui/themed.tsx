import { render } from "@testing-library/react";
import type { ReactElement } from "react";

export const THEMES = ["light", "dark"] as const;
export type Theme = (typeof THEMES)[number];

/** Renders under <html data-ui="next" data-theme=...>; returns a snapshot-stable HTML string. */
export function renderThemed(node: ReactElement, theme: Theme) {
  document.documentElement.dataset.ui = "next";
  document.documentElement.dataset.theme = theme;
  const result = render(node);
  return result;
}

/** React ids differ by test order, so strip them before snapshotting. */
export function stableHtml(html: string): string {
  return html.replace(/\s(id|aria-controls|aria-labelledby)="[^"]*"/g, "");
}

export function snapshotHtml(container: HTMLElement, theme: Theme): string {
  return `<!-- data-theme=${theme} -->\n${stableHtml(container.innerHTML)}`;
}
