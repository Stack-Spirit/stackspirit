import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const root = resolve(__dirname, "../..");
const css = readFileSync(resolve(root, "next/theme.css"), "utf8");

function block(startMarker: string): string {
  const start = css.indexOf(startMarker);
  expect(start).toBeGreaterThan(-1);
  return css.slice(start, css.indexOf("\n}", start));
}

function roles(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const match of text.matchAll(/--ui-([a-z-]+):\s*([^;]+);/g)) out[match[1] ?? ""] = (match[2] ?? "").trim();
  return out;
}

const light = roles(block(':root[data-ui="next"] {'));
const dark = roles(block(':root[data-ui="next"][data-theme="dark"] {'));
const darkMedia = roles(block('@media (prefers-color-scheme: dark) {'));

const luminance = (hex = "#000000") => {
  const [r = 0, g = 0, b = 0] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const ratio = (a: string | undefined, b: string | undefined) => {
  const [la, lb] = [luminance(a), luminance(b)];
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
};

const SURFACES = ["surface-canvas", "surface-raised", "surface-overlay", "surface-hover", "surface-selected"];
const NAMED = ["surface-canvas", "surface-raised", "surface-overlay", "border-subtle", "border-strong", "text-primary", "text-secondary", "text-muted", "accent", "state-focus"];

describe.each([
  ["light", light],
  ["dark", dark],
] as const)("role tokens (%s)", (_name, tokens) => {
  it("defines every role token", () => {
    for (const key of [...NAMED, "accent-hover", "surface-hover", "surface-selected", "accent-ink"]) expect(tokens[key] ?? "", key).toMatch(/^#[0-9a-f]{6}$/);
  });

  it("keeps text readable (AA 4.5:1) on every surface", () => {
    for (const surface of SURFACES) {
      for (const text of ["text-primary", "text-secondary", "text-muted", "accent"]) {
        expect(ratio(tokens[text], tokens[surface]), `${text} on ${surface}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it("keeps focus ring and strong border visible (3:1)", () => {
    for (const surface of SURFACES) {
      expect(ratio(tokens["state-focus"], tokens[surface]), `focus on ${surface}`).toBeGreaterThanOrEqual(3);
    }
    for (const surface of ["surface-canvas", "surface-raised", "surface-overlay"]) {
      expect(ratio(tokens["border-strong"], tokens[surface]), `border on ${surface}`).toBeGreaterThanOrEqual(3);
    }
  });

  it("stays inside the Meadow hue (no new hues)", () => {
    for (const [key, value] of Object.entries(tokens)) {
      if (!value.startsWith("#")) continue;
      const [r = 0, g = 0, b = 0] = [1, 3, 5].map((i) => parseInt(value.slice(i, i + 2), 16));
      const max = Math.max(r, g, b);
      const min = Math.min(r, g, b);
      if ((max - min) / 255 < 0.04) continue; // neutral
      const d = max - min;
      const hue = max === g ? 60 * (2 + (b - r) / d) : max === r ? (60 * ((g - b) / d) + 360) % 360 : 60 * (4 + (r - g) / d);
      expect(hue, key).toBeGreaterThanOrEqual(70);
      expect(hue, key).toBeLessThanOrEqual(150);
    }
  });
});

it("system-dark values match the explicit dark theme", () => {
  expect(darkMedia).toEqual(dark);
});

it("accent ink is legible on the accent fill in both themes", () => {
  for (const tokens of [light, dark]) expect(ratio(tokens["accent-ink"], tokens["accent"])).toBeGreaterThanOrEqual(4.5);
});

it("components use role tokens only: no raw colours in src/ui", () => {
  const dir = resolve(root, "ui");
  for (const file of readdirSync(dir)) {
    const text = readFileSync(resolve(dir, file), "utf8");
    expect(text, file).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(text, file).not.toMatch(/\b(rgba?|hsla?)\(/);
    expect(text, file).not.toMatch(/var\(--nx-/);
  }
});
