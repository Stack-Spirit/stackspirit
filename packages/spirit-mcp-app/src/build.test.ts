import { spawnSync } from "node:child_process";
import { readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { describe, expect, it } from "vitest";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const script = join(root, "scripts", "build-mcp-app.mjs");

describe("build-mcp-app", () => {
  it("builds one self-contained HTML file under 350 KiB with no network use", async () => {
    const run = spawnSync(process.execPath, [script], { cwd: root, encoding: "utf8" });
    expect(run.status, run.stdout + run.stderr).toBe(0);

    const out = join(root, "packages", "spirit-mcp-app", "dist", "index.html");
    const bytes = statSync(out).size;
    expect(bytes).toBeLessThan(350 * 1024);
    const html = readFileSync(out, "utf8");
    expect(html).not.toMatch(/<script\b[^>]*\bsrc\s*=/i);
    expect(html).not.toMatch(/<link\b[^>]*\bhref\s*=/i);
    expect(html).not.toMatch(/https?:\/\/[^"'\s)]*\.(js|css|woff2?)\b/i);
    expect(html).not.toMatch(/\bfetch\s*\(/);
    expect(html).not.toMatch(/new\s+WebSocket\s*\(/);
    expect(html).toContain("#43a85a"); // Meadow primary is inlined
  }, 180_000);

  it("the CSP checker rejects CDN, fetch, WebSocket and oversize files", async () => {
    const mod = (await import(/* @vite-ignore */ pathToFileURL(script).href)) as {
      checkHtml: (html: string, bytes?: number) => string[];
    };
    expect(mod.checkHtml("<html><script>1</script></html>")).toEqual([]);
    expect(mod.checkHtml('<script src="https://cdn.example/x.js"></script>')).not.toEqual([]);
    expect(mod.checkHtml('<link rel="stylesheet" href="/x.css">')).not.toEqual([]);
    expect(mod.checkHtml("<script>fetch('/x')</script>")).not.toEqual([]);
    expect(mod.checkHtml("<script>new WebSocket('wss://x')</script>")).not.toEqual([]);
    expect(mod.checkHtml("<p>ok</p>", 350 * 1024)).not.toEqual([]);
  });
});
