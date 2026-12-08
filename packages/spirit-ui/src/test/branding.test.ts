import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

/** Walks the non-test UI sources (and the MCP app) for user-facing copy. */
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      return name === "test" || name === "__snapshots__" ? [] : sources(path);
    }
    return /\.(ts|tsx)$/.test(name) && !/\.test\.(ts|tsx)$/.test(name) ? [path] : [];
  });
}

describe("user-facing branding", () => {
  it("never shows the STACKSPIRIT name in UI or MCP app sources", () => {
    const roots = [join(__dirname, ".."), join(__dirname, "../../../spirit-mcp-app/src")];
    const offenders = roots
      .flatMap(sources)
      .filter((file) => /\bSTACKSPIRIT\b(?!-CONTRACT)/.test(readFileSync(file, "utf8")));
    expect(offenders).toEqual([]);
  });
});
