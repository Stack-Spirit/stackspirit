import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type { ChatUsageView } from "../../bridge/wire";
import { ComposerStats } from "../../next/ComposerBar";

const base: ChatUsageView = {
  context_tokens_used: 2_000,
  context_limit: 100_000,
  input_tokens: 26_000,
  output_tokens: 20_000,
  cache_read_tokens: 26_000,
  turns: 2,
  cost_usd: null,
};

describe("composer stats bar", () => {
  it("renders three groups in reference order with the context ring last", () => {
    render(<ComposerStats usage={{ ...base, steps: 5, tokens_per_second: 175 }} />);
    const line = screen.getByTestId("usage-stats");
    expect(screen.getByTestId("usage-pill-turns")).toHaveTextContent("2 turns 5 steps · 175 tok/s");
    expect(screen.getByTestId("usage-pill-tokens")).toHaveTextContent("72K tok · Cache hit 50%");
    expect(screen.getByTestId("context-meter")).toHaveTextContent("2%");
    expect(line.children).toHaveLength(3);
    expect(line.lastElementChild).toContainElement(screen.getByTestId("context-meter"));
  });

  it("drops the old pills and dashes", () => {
    render(<ComposerStats usage={null} surface="local" model="X" workspace="W" />);
    expect(screen.getByTestId("usage-stats").textContent).toBe("");
  });

  it("omits fields the bridge cannot supply", () => {
    render(<ComposerStats usage={{ ...base, cache_read_tokens: null, context_limit: null }} />);
    expect(screen.queryByTestId("usage-pill-steps")).not.toBeInTheDocument();
    expect(screen.queryByTestId("usage-pill-rate")).not.toBeInTheDocument();
    expect(screen.getByTestId("usage-pill-tokens").textContent).not.toMatch(/Cache hit/);
    expect(screen.queryByTestId("context-meter")).not.toBeInTheDocument();
  });

  it("opens on hover and click, closes on Escape and outside click", () => {
    render(<ComposerStats usage={{ ...base, steps: 5, tokens_per_second: 175 }} />);
    const trigger = screen.getByTestId("usage-pill-tokens");
    fireEvent.mouseEnter(trigger.parentElement!);
    expect(screen.getByTestId("usage-popover-tokens")).toHaveTextContent("Cache read");
    fireEvent.mouseLeave(trigger.parentElement!);
    expect(screen.queryByTestId("usage-popover-tokens")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("context-meter"));
    expect(screen.getByTestId("context-popover")).toHaveTextContent("Remaining");
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByTestId("context-popover")).not.toBeInTheDocument();
    fireEvent.click(trigger);
    fireEvent.pointerDown(document.body);
    expect(screen.queryByTestId("usage-popover-tokens")).not.toBeInTheDocument();
  });
});
