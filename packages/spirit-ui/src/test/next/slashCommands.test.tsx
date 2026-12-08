import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { ChatUsageView } from "../../bridge/wire";
import { ComposerBar, ComposerStats } from "../../next/ComposerBar";
import {
  exactSlashCommand,
  filterSlashCommands,
  slashQuery,
} from "../../next/slashCommands";

const usage: ChatUsageView = {
  context_tokens_used: 20_000,
  context_limit: 100_000,
  input_tokens: 1000,
  output_tokens: 1000,
  cache_read_tokens: null,
  turns: 2,
  cost_usd: null,
};

function bar(props: Partial<React.ComponentProps<typeof ComposerBar>> = {}) {
  const handlers = {
    onSend: vi.fn(),
    onStop: vi.fn(),
    onStart: vi.fn(),
    onCompact: vi.fn().mockResolvedValue(undefined),
    onOpenModelPicker: vi.fn(),
  };
  render(
    <ComposerBar
      session="local"
      placeholder="Message"
      model={null}
      modelMissing
      disabled={false}
      streaming={false}
      stopped={false}
      usage={usage}
      {...handlers}
      {...props}
    />,
  );
  return handlers;
}

const field = () => screen.getByLabelText("Message") as HTMLTextAreaElement;

describe("slash command helpers", () => {
  it("detects a leading slash word only", () => {
    expect(slashQuery("/")).toBe("");
    expect(slashQuery("/Co")).toBe("co");
    expect(slashQuery("hi /co")).toBeNull();
    expect(slashQuery("/compact now")).toBeNull();
  });

  it("filters by prefix first", () => {
    expect(filterSlashCommands("").map((c) => c.name)).toHaveLength(5);
    expect(filterSlashCommands("co").map((c) => c.name)).toEqual(["compact"]);
    expect(filterSlashCommands("m").map((c) => c.name)).toEqual(["model", "compact"]);
    expect(filterSlashCommands("zzz")).toEqual([]);
    expect(exactSlashCommand(" /compact ")?.id).toBe("compact");
    expect(exactSlashCommand("/comp")).toBeNull();
  });
});

describe("slash palette in the composer", () => {
  it("opens on / and filters while typing", async () => {
    const user = userEvent.setup();
    bar();
    await user.type(field(), "/");
    expect(screen.getByRole("listbox", { name: "Commands" })).toBeInTheDocument();
    expect(screen.getAllByRole("option")).toHaveLength(5);
    await user.type(field(), "mo");
    expect(screen.getAllByRole("option")).toHaveLength(1);
    expect(screen.getByRole("option")).toHaveTextContent("/model");
  });

  it("does not open for a slash in the middle of text", async () => {
    const user = userEvent.setup();
    bar();
    await user.type(field(), "see /co");
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("selects with arrows, completes with Tab and dismisses with Escape", async () => {
    const user = userEvent.setup();
    bar();
    await user.type(field(), "/");
    expect(screen.getByTestId("slash-option-compact")).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{ArrowDown}");
    expect(screen.getByTestId("slash-option-model")).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{ArrowUp}{ArrowUp}");
    expect(screen.getByTestId("slash-option-handoff")).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{Tab}");
    expect(field().value).toBe("/handoff");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  });

  it("Enter on /compact calls onCompact and never sends a message", async () => {
    const user = userEvent.setup();
    const h = bar();
    await user.type(field(), "/compact{Enter}");
    await waitFor(() => expect(h.onCompact).toHaveBeenCalledTimes(1));
    expect(h.onSend).not.toHaveBeenCalled();
    expect(field().value).toBe("");
    expect(await screen.findByText("Session compacted.")).toBeInTheDocument();
  });

  it("runs /compact even after the palette was dismissed", async () => {
    const user = userEvent.setup();
    const h = bar();
    await user.type(field(), "/compact{Escape}{Enter}");
    await waitFor(() => expect(h.onCompact).toHaveBeenCalledTimes(1));
    expect(h.onSend).not.toHaveBeenCalled();
  });

  it("shows the store's compacting state and typed error", () => {
    const { rerender } = render(
      <ComposerBar
        session="local"
        placeholder="Message"
        model={null}
        modelMissing
        disabled={false}
        streaming={false}
        stopped={false}
        usage={usage}
        onSend={vi.fn()}
        onStop={vi.fn()}
        onStart={vi.fn()}
        onCompact={vi.fn().mockResolvedValue(undefined)}
        compactBusy
      />,
    );
    expect(screen.getByTestId("slash-notice")).toHaveTextContent("Compacting…");
    rerender(
      <ComposerBar
        session="local"
        placeholder="Message"
        model={null}
        modelMissing
        disabled={false}
        streaming={false}
        stopped={false}
        usage={usage}
        onSend={vi.fn()}
        onStop={vi.fn()}
        onStart={vi.fn()}
        onCompact={vi.fn().mockResolvedValue(undefined)}
        compactError={{ message: "engine refused" } as never}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Compact failed: engine refused");
  });

  it("runs a command on click", async () => {
    const user = userEvent.setup();
    const h = bar();
    await user.type(field(), "/");
    await user.click(screen.getByTestId("slash-option-model"));
    expect(h.onOpenModelPicker).toHaveBeenCalledTimes(1);
  });

  it("/stop stops only while streaming; /new is Local-only", async () => {
    const user = userEvent.setup();
    const h = bar({ streaming: true });
    await user.type(field(), "/stop{Enter}");
    expect(h.onStop).toHaveBeenCalledTimes(1);
    expect(h.onSend).not.toHaveBeenCalled();
    await user.type(field(), "/new{Enter}");
    expect(h.onStart).toHaveBeenCalledTimes(1);
  });

  it("explains /new and /stop when unavailable", async () => {
    const user = userEvent.setup();
    const h = bar({ session: "global" });
    await user.type(field(), "/new{Enter}");
    expect(h.onStart).not.toHaveBeenCalled();
    expect(screen.getByTestId("slash-notice")).toHaveTextContent(/use \/handoff/);
  });

  it("sends ordinary text normally", async () => {
    const user = userEvent.setup();
    const h = bar();
    await user.type(field(), "hello{Enter}");
    expect(h.onSend).toHaveBeenCalledWith("hello", expect.anything());
  });
});

describe("context ring Compact button", () => {
  function open() {
    fireEvent.click(screen.getByTestId("context-meter"));
    return screen.getByTestId("context-popover");
  }

  it("calls onCompact", () => {
    const onCompact = vi.fn();
    render(<ComposerStats usage={usage} onCompact={onCompact} />);
    open();
    fireEvent.click(screen.getByRole("button", { name: "Compact session" }));
    expect(onCompact).toHaveBeenCalledTimes(1);
  });

  it("is disabled while compacting and when read-only", () => {
    const { rerender } = render(<ComposerStats usage={usage} onCompact={vi.fn()} compacting />);
    open();
    expect(screen.getByTestId("context-compact")).toBeDisabled();
    expect(screen.getByTestId("context-compact")).toHaveTextContent("Compacting…");
    rerender(<ComposerStats usage={usage} onCompact={vi.fn()} readOnly />);
    expect(screen.getByTestId("context-compact")).toBeDisabled();
    expect(screen.getByTestId("context-compact")).toHaveTextContent("Compact session");
  });

  it("is absent without onCompact", () => {
    render(<ComposerStats usage={usage} />);
    open();
    expect(screen.queryByTestId("context-compact")).not.toBeInTheDocument();
  });
});
