import { act, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { EmptyState, FocusRing, Menu, MenuGroup, MenuItem, Row, ScrollRegion, Seat, Toolbar } from "../../ui";
import { THEMES, renderThemed, snapshotHtml } from "./themed";

function PickerMenu({ onSelect = () => undefined }: { onSelect?: (v: string) => void }) {
  return (
    <>
      <button type="button">outside</button>
      <Menu label="Model" placement="above" trigger={(props) => <Seat {...props} label="Flash" value="High" />}>
        <MenuGroup label="Models">
          <MenuItem value="High" chevron onSelect={() => onSelect("effort")}>Effort</MenuItem>
          <MenuItem selected onSelect={() => onSelect("flash")}>Flash</MenuItem>
          <MenuItem disabled>Locked</MenuItem>
        </MenuGroup>
        <MenuGroup label="Other">
          <MenuItem onSelect={() => onSelect("pro")}>Pro</MenuItem>
        </MenuGroup>
      </Menu>
    </>
  );
}

describe.each(THEMES)("primitives (%s)", (theme) => {
  it("Menu + Seat + MenuGroup snapshot (open)", async () => {
    const { container } = renderThemed(<PickerMenu />, theme);
    await userEvent.click(screen.getByRole("button", { name: /Flash/ }));
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("Seat snapshot (closed)", () => {
    const { container } = renderThemed(<Seat label="Flash" value="High" />, theme);
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("ScrollRegion snapshot", () => {
    const { container } = renderThemed(
      <ScrollRegion aria-label="Jobs" role="region" maxHeight="120px">
        <p>one</p>
      </ScrollRegion>,
      theme,
    );
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("Row snapshot", () => {
    const { container } = renderThemed(
      <>
        <Row title="Plain" meta="2m" />
        <Row title="Selected" detail="waiting on review" lines={2} meta="now" selected onSelect={() => undefined} />
      </>,
      theme,
    );
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("EmptyState snapshot", () => {
    const { container } = renderThemed(<EmptyState title="No jobs" description="Queue one to get started." action={<button type="button">New job</button>} />, theme);
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("FocusRing snapshot", () => {
    const { container } = renderThemed(
      <>
        <FocusRing><button type="button" className="x">a</button></FocusRing>
        <FocusRing offset="standalone"><button type="button">b</button></FocusRing>
      </>,
      theme,
    );
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });

  it("Toolbar snapshot", () => {
    const { container } = renderThemed(<Toolbar label="Jobs" title="Jobs" actions={<button type="button">Add</button>} />, theme);
    expect(snapshotHtml(container, theme)).toMatchSnapshot();
  });
});

describe("Menu keyboard and focus", () => {
  it("opens with ArrowDown, roves, skips disabled, wraps, and Home/End", async () => {
    const user = userEvent.setup();
    renderThemed(<PickerMenu />, "light");
    screen.getByRole("button", { name: /Flash/ }).focus();
    await user.keyboard("{ArrowDown}");
    const menu = screen.getByRole("menu", { name: "Model" });
    expect(menu).toBeInTheDocument();
    // Selected item receives focus on open.
    expect(screen.getByRole("menuitem", { name: "Flash" })).toHaveFocus();
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: "Pro" })).toHaveFocus(); // Locked skipped
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("menuitem", { name: /Effort/ })).toHaveFocus(); // wrap
    await user.keyboard("{End}");
    expect(screen.getByRole("menuitem", { name: "Pro" })).toHaveFocus();
    await user.keyboard("{Home}");
    expect(screen.getByRole("menuitem", { name: /Effort/ })).toHaveFocus();
    await user.keyboard("{ArrowUp}");
    expect(screen.getByRole("menuitem", { name: "Pro" })).toHaveFocus();
  });

  it("typeahead jumps to the matching item", async () => {
    const user = userEvent.setup();
    renderThemed(<PickerMenu />, "dark");
    await user.click(screen.getByRole("button", { name: /Flash/ }));
    await user.keyboard("p");
    expect(screen.getByRole("menuitem", { name: "Pro" })).toHaveFocus();
  });

  it("Escape closes and returns focus to the trigger", async () => {
    const user = userEvent.setup();
    renderThemed(<PickerMenu />, "light");
    const trigger = screen.getByRole("button", { name: /Flash/ });
    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger).toHaveFocus();
  });

  it("Enter selects, closes and returns focus; disabled items do nothing", async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    renderThemed(<PickerMenu onSelect={onSelect} />, "light");
    const trigger = screen.getByRole("button", { name: /Flash/ });
    await user.click(trigger);
    await user.click(screen.getByRole("menuitem", { name: "Locked" }));
    expect(screen.getByRole("menu")).toBeInTheDocument();
    await user.keyboard("{End}{Enter}");
    expect(onSelect).toHaveBeenCalledWith("pro");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(trigger).toHaveFocus();
  });

  it("outside pointer closes; Tab closes", async () => {
    const user = userEvent.setup();
    renderThemed(<PickerMenu />, "dark");
    await user.click(screen.getByRole("button", { name: /Flash/ }));
    await user.click(screen.getByRole("button", { name: "outside" }));
    expect(screen.queryByRole("menu")).toBeNull();
    await user.click(screen.getByRole("button", { name: /Flash/ }));
    await user.keyboard("{Tab}");
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("groups are labelled and the trigger reflects state", async () => {
    const user = userEvent.setup();
    renderThemed(<PickerMenu />, "light");
    const trigger = screen.getByRole("button", { name: /Flash/ });
    expect(trigger).toHaveAttribute("aria-haspopup", "menu");
    await user.click(trigger);
    expect(screen.getByRole("group", { name: "Models" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Other" })).toBeInTheDocument();
  });
});

describe("Row keyboard and focus", () => {
  it("is focusable and activates on Enter and Space when interactive", async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    renderThemed(<Row title="Job" onSelect={onSelect} />, "light");
    await user.tab();
    const row = screen.getByRole("button", { name: /Job/ });
    expect(row).toHaveFocus();
    expect(row).toHaveClass("ui-focusable");
    await user.keyboard("{Enter} ");
    expect(onSelect).toHaveBeenCalledTimes(2);
  });

  it("static rows are not tab stops; selected marks aria-current", () => {
    renderThemed(<Row title="Job" selected />, "dark");
    const row = screen.getByText("Job").closest(".ui-row")!;
    expect(row).not.toHaveAttribute("tabindex");
    expect(row).toHaveAttribute("aria-current", "true");
  });

  it("clamps to the declared line count", () => {
    renderThemed(<Row title="Job" detail="why" lines={2} />, "light");
    expect(document.querySelector(".ui-row")).toHaveAttribute("data-lines", "2");
  });
});

describe("Toolbar keyboard", () => {
  it("arrow keys move focus between actions", async () => {
    const user = userEvent.setup();
    renderThemed(<Toolbar label="Jobs" title="Jobs" actions={<><button type="button">A</button><button type="button">B</button></>} />, "light");
    screen.getByRole("button", { name: "A" }).focus();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("button", { name: "B" })).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    expect(screen.getByRole("button", { name: "A" })).toHaveFocus();
    await user.keyboard("{ArrowLeft}");
    expect(screen.getByRole("button", { name: "B" })).toHaveFocus();
    await user.keyboard("{Home}");
    expect(screen.getByRole("button", { name: "A" })).toHaveFocus();
  });
});

describe("FocusRing and ScrollRegion", () => {
  it("adds the ring class and offset mode, keeping the child's class", () => {
    renderThemed(<FocusRing offset="standalone"><button type="button" className="mine">x</button></FocusRing>, "light");
    const button = screen.getByRole("button");
    expect(button).toHaveClass("mine", "ui-focus-ring");
    expect(button).toHaveAttribute("data-offset", "standalone");
    button.focus();
    expect(button).toHaveFocus();
  });

  it("ScrollRegion is keyboard-reachable and reports edge fades from scroll position", () => {
    renderThemed(<ScrollRegion role="region" aria-label="Rows" maxHeight="100px"><div>content</div></ScrollRegion>, "dark");
    const region = screen.getByRole("region", { name: "Rows" });
    expect(region).toHaveAttribute("tabindex", "0");
    Object.defineProperty(region, "clientHeight", { configurable: true, value: 100 });
    Object.defineProperty(region, "scrollHeight", { configurable: true, value: 300 });
    act(() => {
      fireEvent.scroll(region);
    });
    expect(region).toHaveAttribute("data-fade-bottom", "true");
    expect(region).toHaveAttribute("data-fade-top", "false");
    region.scrollTop = 100;
    act(() => {
      fireEvent.scroll(region);
    });
    expect(region).toHaveAttribute("data-fade-top", "true");
    region.scrollTop = 200;
    act(() => {
      fireEvent.scroll(region);
    });
    expect(region).toHaveAttribute("data-fade-bottom", "false");
  });

  it("EmptyState renders title, sentence and one action", () => {
    renderThemed(<EmptyState title="Nothing" description="Add one." action={<button type="button">Add</button>} />, "light");
    expect(screen.getByRole("heading", { name: "Nothing" })).toBeInTheDocument();
    expect(screen.getAllByRole("button")).toHaveLength(1);
  });
});
