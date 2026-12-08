import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { AssistantMarkdown, safeHref } from "../../next/AssistantMarkdown";

function md(text: string) {
  return render(<AssistantMarkdown text={text} />);
}

describe("AssistantMarkdown", () => {
  it("renders headings, emphasis, strikethrough, inline code and safe links", () => {
    const { container } = md("# Title\n\n###### Small\n\n**b** *i* ~~s~~ `c` [ok](https://x.dev) 🎉");
    expect(container.querySelector("h1")?.textContent).toBe("Title");
    expect(container.querySelector("h6")).not.toBeNull();
    expect(container.querySelector("strong")?.textContent).toBe("b");
    expect(container.querySelector("em")?.textContent).toBe("i");
    expect(container.querySelector("del")?.textContent).toBe("s");
    expect(container.querySelector("p code")?.textContent).toBe("c");
    const a = container.querySelector("a")!;
    expect(a.getAttribute("href")).toBe("https://x.dev");
    expect(a.getAttribute("rel")).toContain("noopener");
    expect(container.textContent).toContain("🎉");
  });

  it("renders a fenced code block with language header and Copy feedback", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    md("```ts\nconst x = 1; // hi\n```");
    expect(screen.getByTestId("md-code-lang").textContent).toBe("ts");
    expect(screen.getByTestId("md-code").querySelector("pre")?.textContent).toBe("const x = 1; // hi");
    fireEvent.click(screen.getByTestId("md-code-copy"));
    await waitFor(() => expect(screen.getByTestId("md-code-copy").textContent).toContain("Copied"));
    expect(writeText).toHaveBeenCalledWith("const x = 1; // hi");
  });

  it("renders GFM tables with alignment in a scroll wrapper", () => {
    const { container } = md("| a | b |\n|:--|--:|\n| 1 | 2 |");
    expect(container.querySelector(".nx-md__table-wrap table")).not.toBeNull();
    expect(container.querySelectorAll("th")).toHaveLength(2);
    expect((container.querySelectorAll("td")[1] as HTMLElement).style.textAlign).toBe("right");
  });

  it("renders nested lists, ordered lists and task checkboxes", () => {
    const { container } = md("- one\n  - nested\n- two\n\n3. x\n4. y\n\n- [x] done\n- [ ] todo");
    expect(container.querySelector("ul ul")).not.toBeNull();
    expect(container.querySelector("ol")?.getAttribute("start")).toBe("3");
    const boxes = container.querySelectorAll<HTMLInputElement>("input[type=checkbox]");
    expect(boxes).toHaveLength(2);
    expect(boxes[0]!.checked).toBe(true);
    expect(boxes[1]!.checked).toBe(false);
  });

  it("renders blockquotes and horizontal rules", () => {
    const { container } = md("> quoted **text**\n\n---\n\nafter");
    expect(container.querySelector("blockquote strong")?.textContent).toBe("text");
    expect(container.querySelector("hr")).not.toBeNull();
  });

  it("never injects raw HTML or unsafe links", () => {
    const { container } = md(
      '<script>alert(1)</script><img src=x onerror=alert(1)>\n\n[bad](javascript:alert(1)) [bad2](data:text/html,x) <b>hi</b>',
    );
    expect(container.querySelector("script")).toBeNull();
    expect(container.querySelector("img")).toBeNull();
    expect(container.querySelector("b")).toBeNull();
    expect(container.querySelector("a")).toBeNull();
    expect(container.textContent).toContain("<script>alert(1)</script>");
    expect(container.querySelector("style")).toBeNull();
  });

  it("allows only http, https, mailto and file hrefs", () => {
    expect(safeHref("mailto:a@b.c")).toBe("mailto:a@b.c");
    expect(safeHref("file:///tmp/x")).toBe("file:///tmp/x");
    expect(safeHref("java\nscript:alert(1)")).toBeNull();
    expect(safeHref("javascript:alert(1)")).toBeNull();
  });
});
