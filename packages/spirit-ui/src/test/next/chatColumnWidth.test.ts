import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import { CHAT_CONTENT_WIDTH_PX, TRANSCRIPT_COLUMN_STYLE } from "../../next/MessageRows";

const css = readFileSync(join(__dirname, "..", "..", "next", "theme.css"), "utf8");

describe("DeepSeek Harness chat column", () => {
  it("uses the 748px reading measure, centred, with a composer 32px wider", () => {
    expect(CHAT_CONTENT_WIDTH_PX).toBe(748);
    expect(TRANSCRIPT_COLUMN_STYLE.width).toContain("var(--nx-chat-content-width, 748px)");
    expect(TRANSCRIPT_COLUMN_STYLE.margin).toBe("0 auto");
    expect(css).toMatch(/--nx-chat-content-width:\s*748px;/);
    expect(css).toMatch(/--nx-composer-card-max-width:\s*calc\(var\(--nx-chat-content-width\) \+ 32px\);/);
  });

  it("keeps the shared rhythm: 4px tool rows, 12px process-to-answer gap", () => {
    expect(css).toMatch(/\.nx-tools \{[^}]*gap: 4px;/);
    expect(css).toMatch(/\.nx-msg--assistant \{[^}]*gap: 12px;/);
    expect(css).toMatch(/\.nx-chat__scroll \{[^}]*overflow-x: clip;/);
  });
});
