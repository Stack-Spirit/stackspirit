#!/usr/bin/env node
// Builds packages/spirit-mcp-app into one self-contained HTML file and enforces the MCP App
// contract: under 350 KiB, no external script/link/CDN, no network API (default-src 'none').
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const MAX_BYTES = 350 * 1024;

/** Returns a list of human-readable violations for an HTML document; empty means compliant. */
export function checkHtml(html, bytes = Buffer.byteLength(html)) {
  const problems = [];
  if (bytes >= MAX_BYTES) problems.push(`size ${bytes} B is not under ${MAX_BYTES} B (350 KiB)`);
  if (/<script\b[^>]*\bsrc\s*=/i.test(html)) problems.push("external <script src>");
  if (/<link\b[^>]*\bhref\s*=/i.test(html)) problems.push("external <link href>");
  if (/<img\b[^>]*\bsrc\s*=\s*["']?https?:/i.test(html)) problems.push("remote <img src>");
  if (/@import\s+(url\()?["']?https?:/i.test(html)) problems.push("CSS @import of a remote URL");
  if (/\burl\(\s*["']?https?:\/\//i.test(html)) problems.push("CSS url() to a remote host");
  if (/\bfetch\s*\(/.test(html)) problems.push("fetch( call");
  if (/\bnew\s+WebSocket\s*\(/.test(html)) problems.push("WebSocket construction");
  if (/\bnew\s+XMLHttpRequest\s*\(/.test(html)) problems.push("XMLHttpRequest reference");
  if (/\bnew\s+EventSource\s*\(/.test(html)) problems.push("EventSource reference");
  if (/\bsendBeacon\s*\(/.test(html)) problems.push("sendBeacon reference");
  const cdn = html.match(/(?:src|href)\s*=\s*["']https?:\/\/[^"']+/gi);
  if (cdn) problems.push(`CDN URL attribute: ${cdn[0]}`);
  return problems;
}

function main() {
  const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const pkg = join(root, "packages", "spirit-mcp-app");
  const vite = join(root, "node_modules", "vite", "bin", "vite.js");
  const run = spawnSync(process.execPath, [vite, "build"], { cwd: pkg, stdio: "inherit" });
  if (run.status !== 0) {
    console.error("build-mcp-app: vite build failed");
    process.exit(run.status ?? 1);
  }
  const out = join(pkg, "dist", "index.html");
  if (!existsSync(out)) {
    console.error("build-mcp-app: dist/index.html was not produced");
    process.exit(1);
  }
  const html = readFileSync(out, "utf8");
  const problems = checkHtml(html, statSync(out).size);
  if (problems.length) {
    console.error(`build-mcp-app: ${out} violates the MCP App contract:`);
    for (const p of problems) console.error(`  - ${p}`);
    process.exit(1);
  }
  console.log(`build-mcp-app: ok, ${(statSync(out).size / 1024).toFixed(1)} KiB, self-contained`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
