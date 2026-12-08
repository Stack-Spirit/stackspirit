import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { PageHeader } from "../../next/PageHeader";
import { resetShellUi } from "../../next/shellUi";

describe("page header", () => {
  it("renders a single toolbar with title, chips and actions", () => {
    resetShellUi();
    render(
      <PageHeader title="Global orchestrator" actions={<button type="button">Take over</button>}>
        <span>Local</span>
      </PageHeader>,
    );
    expect(screen.getAllByRole("toolbar")).toHaveLength(1);
    const bar = screen.getByRole("toolbar");
    expect(bar).toContainElement(screen.getByText("Local"));
    expect(bar).toContainElement(screen.getByRole("button", { name: "Take over" }));
    expect(bar).toContainElement(screen.getByTestId("panel-toggle"));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Global orchestrator");
  });

  it("is one thin bar: title, host and status inline on the left, actions then the toggle on the right", () => {
    resetShellUi();
    render(
      <PageHeader
        title="Global orchestrator"
        host={<button type="button">Local · macbook</button>}
        actions={<button type="button">Take over</button>}
      >
        <span>Active on Antigravity · macbook · Idle</span>
      </PageHeader>,
    );
    const bar = screen.getByRole("toolbar");
    const title = screen.getByRole("heading", { level: 1 });
    const status = screen.getByText("Active on Antigravity · macbook · Idle");
    const take = screen.getByRole("button", { name: "Take over" });
    const host = screen.getByRole("button", { name: "Local · macbook" });
    const toggle = screen.getByTestId("panel-toggle");
    const order = (a: Node, b: Node) =>
      Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
    expect(order(title, host) && order(host, status) && order(status, take) && order(take, toggle)).toBe(true);
    // Title and host share one line (the lead); the toggle is the very last control in the bar.
    expect(title.parentElement).toHaveClass("nx-chat-head__lead");
    expect(host.closest(".nx-chat-head__lead")).toBe(title.parentElement);
    expect(bar.querySelector(".nx-chat-head__actions")?.lastElementChild).toBe(toggle);
    expect(bar.querySelector(".nx-chat-head__actions")).toContainElement(take);
    // No second row unless a note is passed, and no <style> element.
    expect(screen.queryByTestId("chat-head-note")).toBeNull();
    expect(document.querySelectorAll("style")).toHaveLength(0);
  });

  it("renders a slim note strip only when a note is given", () => {
    resetShellUi();
    render(<PageHeader title="Global orchestrator" note={<span>Takeover is unavailable.</span>} />);
    expect(screen.getByTestId("chat-head-note")).toHaveTextContent("Takeover is unavailable.");
  });
});
