import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { ChatModelView, SessionId } from "../../bridge/wire";
import { ComposerBar } from "../../next/ComposerBar";

const MODEL: ChatModelView = {
  id: "deepseek/flash",
  label: "DeepSeek-V4.1-Flash",
  provider: "deepseek",
  tier: "byok",
  variants: ["low", "high"],
};

function setup(session: SessionId = "local", extra: Record<string, unknown> = {}) {
  const onSend = vi.fn();
  render(
    <ComposerBar
      session={session}
      placeholder="Message"
      model={MODEL}
      models={[MODEL]}
      modelMissing={false}
      disabled={false}
      streaming={false}
      stopped={false}
      onSend={onSend}
      onStop={() => {}}
      onStart={() => {}}
      onSelectModel={() => {}}
      {...extra}
    />,
  );
  return { onSend };
}

const png = () => new File(["png"], "shot.png", { type: "image/png" });
const txt = () => new File(["hello world"], "notes.txt", { type: "text/plain" });
const dt = (files: File[]) => ({ files, types: ["Files"] });

describe("composer drag and drop", () => {
  it("shows the dropzone overlay while files are dragged over the window", () => {
    setup();
    expect(screen.queryByTestId("composer-dropzone")).not.toBeInTheDocument();
    fireEvent.dragEnter(window, { dataTransfer: dt([png()]) });
    expect(screen.getByTestId("composer-dropzone")).toHaveTextContent("Drop to attach");
    fireEvent.dragLeave(window, { dataTransfer: dt([png()]) });
    expect(screen.queryByTestId("composer-dropzone")).not.toBeInTheDocument();
  });

  it("ignores drags that carry no files", () => {
    setup();
    fireEvent.dragEnter(window, { dataTransfer: { files: [], types: ["text/plain"] } });
    expect(screen.queryByTestId("composer-dropzone")).not.toBeInTheDocument();
  });

  it("attaches dropped images and files with previews, sizes and remove buttons", async () => {
    setup();
    fireEvent.drop(screen.getByTestId("composer-form"), { dataTransfer: dt([png(), txt()]) });
    expect(await screen.findByTestId("attachment-image")).toHaveTextContent("shot.png");
    const file = screen.getByTestId("attachment-file");
    expect(file).toHaveTextContent("notes.txt");
    expect(file).toHaveTextContent("11 B");
    expect(screen.queryByTestId("composer-dropzone")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Remove notes.txt" }));
    expect(screen.queryByTestId("attachment-file")).not.toBeInTheDocument();
    expect(screen.getByTestId("attachment-image")).toBeInTheDocument();
  });

  it("routes a drop anywhere on the window into the composer", async () => {
    setup();
    fireEvent.drop(document.body, { dataTransfer: dt([txt()]) });
    expect(await screen.findByTestId("attachment-file")).toHaveTextContent("notes.txt");
  });

  it("attaches a pasted image", async () => {
    setup();
    fireEvent.paste(screen.getByRole("textbox"), { clipboardData: { files: [png()] } });
    expect(await screen.findByTestId("attachment-image")).toHaveTextContent("shot.png");
  });

  it("sends attachments with the message", async () => {
    const { onSend } = setup("global");
    fireEvent.drop(screen.getByTestId("composer-form"), { dataTransfer: dt([txt()]) });
    await screen.findByTestId("attachment-file");
    await userEvent.type(screen.getByRole("textbox"), "look{Enter}");
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    const options = onSend.mock.calls[0]?.[1];
    expect(options.attachments).toEqual([
      expect.objectContaining({ filename: "notes.txt", mime: "text/plain" }),
    ]);
    expect(screen.queryByTestId("composer-attachments")).not.toBeInTheDocument();
  });
});

describe("stats bar", () => {
  const cases: Array<[SessionId, string | null]> = [
    ["global", "my-server"],
    ["project:abc", "abc"],
    ["local", null],
  ];
  it.each(cases)("renders the same three groups for %s", (session, workspace) => {
    setup(session, {
      workspace,
      usage: {
        context_tokens_used: 5_000,
        context_limit: 100_000,
        input_tokens: 4_000,
        output_tokens: 1_000,
        cache_read_tokens: 2_000,
        turns: 3,
        cost_usd: 0.12,
        tokens_per_second: 40,
      },
    });
    const bar = screen.getByTestId("usage-stats");
    expect(screen.queryByTestId("usage-pill-surface")).not.toBeInTheDocument();
    expect(screen.queryByTestId("usage-pill-model")).not.toBeInTheDocument();
    expect(screen.queryByTestId("usage-pill-workspace")).not.toBeInTheDocument();
    expect(screen.getByTestId("usage-pill-rate")).toHaveTextContent("40 tok/s");
    expect(screen.getByTestId("usage-pill-tokens")).toHaveTextContent("7K tok");
    expect(screen.getByTestId("context-meter")).toHaveTextContent("5%");
    expect(bar.children).toHaveLength(3);
  });

  it.each(cases)("shows no placeholder clutter for %s with no usage", (session) => {
    setup(session);
    expect(screen.getByTestId("usage-stats").textContent).toBe("");
    expect(screen.getByTestId("composer-dock")).toBeInTheDocument();
  });
});
