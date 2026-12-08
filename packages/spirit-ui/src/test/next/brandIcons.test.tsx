import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { BRAND_ICON_IDS, BrandIcon } from "../../next/HarnessIcons";

describe("brand icons", () => {
  it("renders every bundled mark offline with a drawn glyph and no external refs", () => {
    for (const id of BRAND_ICON_IDS) {
      const { container, unmount } = render(<BrandIcon id={id} name={id} />);
      const svg = container.querySelector("svg")!;
      expect(svg).toHaveAttribute("data-icon", id);
      expect(svg.querySelectorAll("path").length).toBeGreaterThan(0);
      expect(svg.innerHTML).not.toMatch(/https?:|<image|href=/);
      unmount();
    }
  });

  it("covers the requested harnesses and CLIs", () => {
    for (const id of ["opencode", "claude-code", "codex", "cursor-cli", "antigravity", "gemini-cli", "grok-build", "stackspirit", "railway", "az", "mcp-postgres"]) {
      expect(BRAND_ICON_IDS).toContain(id);
    }
  });
});
