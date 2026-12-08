import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

// Packaged Tauri injects a style-src hash for index.html's inline <style>, which makes WKWebView
// ignore 'unsafe-inline': every runtime <style> tag React renders is then silently dropped.
// Component CSS therefore lives in theme.css, never in a rendered <style> element.
const SRC = join(__dirname, "..", "..");

function tsxFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return tsxFiles(path);
    return path.endsWith(".tsx") ? [path] : [];
  });
}

describe("no runtime <style> tags", () => {
  it("renders no <style> element from any .tsx file under packages/spirit-ui/src", () => {
    const offenders = tsxFiles(SRC).filter(
      (file) => !file.includes(`${join("src", "test")}`) && /<style[\s>]/.test(readFileSync(file, "utf8")),
    );
    expect(offenders).toEqual([]);
  });
});
