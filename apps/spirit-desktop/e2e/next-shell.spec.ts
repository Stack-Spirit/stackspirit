import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Locator, type Page } from "@playwright/test";

import { E2E_LOCK, E2E_TIMEOUT } from "./support";

test.describe.configure({ lock: E2E_LOCK, timeout: E2E_TIMEOUT });

// The details panel slides and fades in; with reduced motion it appears at once, so
// axe measures the finished colours instead of a half-transparent animation frame.
test.use({ contextOptions: { reducedMotion: "reduce" } });

const WCAG_TAGS = ["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"];
const BRAND_GREEN = "rgb(67, 168, 90)";
const GREEN_STRONG = "rgb(46, 127, 72)";

async function expectNoWcagViolations(page: Page) {
  const results = await new AxeBuilder({ page }).withTags(WCAG_TAGS).analyze();
  expect(
    results.violations.map((violation) => ({
      id: violation.id,
      targets: violation.nodes.map((node) => node.target.join(" ")),
    })),
  ).toEqual([]);
}

// Meadow is the only shell; the query only selects the mock scenario and theme.
const url = (scenario: string, theme: "light" | "dark" = "light") =>
  `/?scenario=${scenario}&theme=${theme}`;

async function connect(page: Page) {
  await page.getByTestId("sidebar-connect").click();
  await expect(page.getByTestId("health-card")).toBeVisible();
}

/**
 * A focused text field must paint a visible state. The global text-entry rule
 * removes the keyboard ring from inputs, so a field without its own calm border
 * step would compute the same border, no shadow and no outline while focused —
 * exactly the regression this audit has to catch.
 */
async function expectCalmFieldFocus(locator: Locator, theme: "light" | "dark") {
  const resting = await locator.evaluate((el) => {
    (el as HTMLElement).blur();
    const style = getComputedStyle(el);
    return {
      border: style.borderTopColor,
      shadow: style.boxShadow,
      outline: style.outlineStyle,
    };
  });

  await locator.focus();
  await expect
    .poll(() => locator.evaluate((el) => getComputedStyle(el).borderTopColor))
    .not.toBe(resting.border);

  const focused = await locator.evaluate((el) => {
    const style = getComputedStyle(el);
    return {
      tag: el.tagName,
      active: el === document.activeElement,
      focusVisible: el.matches(":focus-visible"),
      border: style.borderTopColor,
      shadow: style.boxShadow,
      outline: style.outlineStyle,
      caret: style.caretColor,
    };
  });

  expect(focused.active).toBe(true);
  expect(focused.focusVisible).toBe(true);
  expect(focused.border).not.toBe(resting.border);
  expect(focused.shadow).toBe("none");
  expect(focused.outline).toBe("none");
  expect(focused.border).not.toContain("67, 168, 90");
  expect(focused.border).not.toContain("46, 127, 72");
  if (focused.tag !== "SELECT") {
    expect(focused.caret).toBe(theme === "light" ? GREEN_STRONG : BRAND_GREEN);
  }
}

test("welcome with no saved server meets WCAG 2.2 AA in light and dark", async ({ page }) => {
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("empty", theme));
    await expect(page.getByRole("heading", { name: "No always-on server connected" })).toBeVisible();
    await expect(page.getByRole("button", { name: /Add server/ })).toBeVisible();
    await expectNoWcagViolations(page);
  }
});

test("setup assistant opens a calm hero, then sends without a password wall", async ({
  page,
}) => {
  await page.goto(url("empty"));
  await page.getByRole("button", { name: /Set up with AI/ }).click();
  await expect(page.getByTestId("session-location")).toContainText("Local");
  await expect(page.getByRole("heading", { name: "StackSpirit", level: 2 })).toBeVisible();
  await expect(page.getByTestId("composer-model")).toContainText("OpenCode free ·");
  // The secure card appears only when the owner asks to connect a new server.
  await expect(page.getByRole("form", { name: "Secure server details" })).toHaveCount(0);
  await expect(page.getByRole("textbox", { name: "Message" })).toBeEnabled();

  await page.getByRole("button", { name: "I have a new VPS" }).click();
  await expect(page.getByText(/Preview reply\./)).toBeVisible();
  await expect(page.getByTestId("preview-tag")).toBeVisible();

  await page.getByTestId("composer-connect-server").click();
  const form = page.getByRole("form", { name: "Secure server details" });
  await expect(form).toBeVisible();
  await form.getByLabel("Server address").fill("203.0.113.50");
  await form.getByLabel("One-time password from your provider").fill("not-a-real-secret");
  await expectNoWcagViolations(page);
  await form.getByRole("button", { name: "Connect securely" }).click();
  await expect(page.getByText(/Server details received for 203.0.113.50/)).toBeVisible();
  await expect(page.getByText("not-a-real-secret")).toHaveCount(0);
});

test("the Message field keeps focus on the hero dock and after a slow turn", async ({
  page,
}) => {
  await page.goto(url("empty"));
  await page.getByRole("button", { name: /Set up with AI/ }).click();
  const message = page.getByRole("textbox", { name: "Message" });
  // The centered hero keeps a comfortable two-line floor; docked it collapses.
  expect(
    await message.evaluate((el) => el.getBoundingClientRect().height),
  ).toBeGreaterThanOrEqual(56);
  await message.fill("keep my focus");
  await page.keyboard.press("Enter");
  await expect(page.getByText(/Preview reply\./)).toBeVisible();
  await expect(page.locator(".nx-hero")).toHaveClass(/nx-hero--docked/);
  await expect(message).toBeFocused();
  expect(await message.evaluate((el) => el.getBoundingClientRect().height)).toBe(36);

  await page.goto(url("chat-slow"));
  await page.getByTestId("sidebar-connect").click();
  await expect(page.getByRole("heading", { name: "Global orchestrator", level: 1 })).toBeVisible();
  const slow = page.getByRole("textbox", { name: "Message" });
  await slow.fill("hold the turn open");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("session-state")).toContainText("Replying…");
  await expect(slow).toBeDisabled();
  await page.getByRole("button", { name: "Stop" }).click();
  await expect(page.getByTestId("session-state")).toContainText("Ready");
  await expect(slow).toBeEnabled();
  await expect(slow).toBeFocused();
  await slow.fill("continue with another model");
  await page.keyboard.press("Enter");
  await expect(page.getByText(/Preview reply\./)).toBeVisible();
});

test("text fields keep a calm focus while buttons keep the keyboard ring", async ({ page }) => {
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("empty", theme));
    await page.getByRole("button", { name: /Set up with AI/ }).click();
    const message = page.getByRole("textbox", { name: "Message" });
    await message.click();

    const textarea = await message.evaluate((el) => {
      const style = getComputedStyle(el);
      return {
        boxShadow: style.boxShadow,
        outline: style.outlineStyle,
        caret: style.caretColor,
      };
    });
    // A click in WebKit is :focus-visible; the field must not paint the global
    // double ring inside the card.
    expect(textarea.boxShadow).toBe("none");
    expect(textarea.outline).toBe("none");
    expect(textarea.caret).toBe(theme === "light" ? GREEN_STRONG : BRAND_GREEN);

    const card = await page.locator(".nx-composer").evaluate((el) => {
      const style = getComputedStyle(el);
      return {
        shadow: style.boxShadow,
        border: style.borderTopColor,
        radius: style.borderRadius,
      };
    });
    // The card is one neutral elevation hairline plus a soft shadow; focus
    // steps the hairline's tone, never a bright Meadow border.
    expect(card.radius).toBe("24px");
    expect(card.border).toBe("rgba(0, 0, 0, 0)");
    expect(card.shadow).toContain("0px 0px 0px 1px");
    expect(card.shadow).not.toContain("67, 168, 90");
    expect(card.shadow).not.toContain("46, 127, 72");

    // Reference geometry: 28px borderless model pill, 32px circular send, and
    // a 22px dock row that never shifts when usage lands.
    expect(
      await page.getByTestId("composer-model").evaluate((el) => el.getBoundingClientRect().height),
    ).toBe(28);
    expect(
      await page.getByRole("button", { name: "Send" }).evaluate(
        (el) => el.getBoundingClientRect().height,
      ),
    ).toBe(32);
    expect(
      await page.getByTestId("composer-dock").evaluate((el) => el.getBoundingClientRect().height),
    ).toBe(22);

    // Keyboard focus still gets the crisp ring on controls.
    await page.keyboard.press("Tab");
    const ring = await page.evaluate(() => {
      const el = document.activeElement;
      return {
        tag: el?.tagName ?? "",
        shadow: el ? getComputedStyle(el).boxShadow : "",
      };
    });
    expect(ring.tag).toBe("BUTTON");
    expect(ring.shadow).toContain("0px 0px 0px 4px");

    // The secure-card fields use the same calm border step and green caret.
    await page.getByTestId("composer-connect-server").click();
    const address = page.getByLabel("Server address");
    await address.click();
    const field = await address.evaluate((el) => {
      const style = getComputedStyle(el);
      return {
        boxShadow: style.boxShadow,
        border: style.borderTopColor,
        caret: style.caretColor,
      };
    });
    expect(field.boxShadow).toBe("none");
    expect(field.border).not.toContain("67, 168, 90");
    expect(field.border).not.toContain("46, 127, 72");
    expect(field.caret).toBe(theme === "light" ? GREEN_STRONG : BRAND_GREEN);

    // The jobs filter is a text field too and follows the same treatment.
    await page.goto(url("busy", theme));
    await page.getByTestId("sidebar-connect").click();
    const sidebar = page.getByRole("navigation", { name: "Sessions" });
    await sidebar.getByRole("button", { name: /^stackspirit/ }).click();
    await sidebar.getByRole("button", { name: /^Workers/ }).click();
    const search = page.locator(".nx-search");
    await search.click();
    const filter = await search.evaluate((el) => {
      const style = getComputedStyle(el);
      return {
        boxShadow: style.boxShadow,
        border: style.borderColor,
        caret: style.caretColor,
      };
    });
    expect(filter.boxShadow).toBe("none");
    expect(filter.border).not.toContain("67, 168, 90");
    expect(filter.border).not.toContain("46, 127, 72");
    expect(filter.caret).toBe(theme === "light" ? GREEN_STRONG : BRAND_GREEN);

    // The classic host wizard shares `.input`; the same calm rule applies.
    await page.goto(url("empty", theme));
    await page.getByRole("button", { name: /Add server/ }).click();
    const label = page.getByLabel(/^Label/);
    await label.click();
    const wizard = await label.evaluate((el) => {
      const style = getComputedStyle(el);
      return {
        boxShadow: style.boxShadow,
        border: style.borderTopColor,
        caret: style.caretColor,
      };
    });
    expect(wizard.boxShadow).toBe("none");
    expect(wizard.border).not.toContain("67, 168, 90");
    expect(wizard.border).not.toContain("46, 127, 72");
    expect(wizard.caret).toBe(theme === "light" ? GREEN_STRONG : BRAND_GREEN);

    // The local engine dialogs wrap their controls in a bare `.field` label.
    // They are still text entry, so each must take the same calm border step;
    // this is the audit that catches a field left with no focus indicator.
    await page.goto(url("gate-d6-ready", theme));
    await connect(page);
    await page.getByTestId("settings-trigger").click();
    await page.getByRole("menuitem", { name: "All settings" }).click();
    await page.getByRole("button", { name: "Show advanced settings" }).click();
    await expect(page.getByTestId("engine-view")).toBeVisible();

    await page.getByTestId("gate-card-local").getByRole("button", { name: "Run locally" }).click();
    const create = page.getByRole("dialog", { name: "Create local orchestrator" });
    await expect(create).toBeVisible();
    for (const name of ["Node", "App", "Project", "Name"]) {
      await expectCalmFieldFocus(create.getByLabel(name, { exact: true }), theme);
    }
    await create.getByRole("button", { name: "Cancel" }).click();

    const panel = page.getByTestId("local-orchestrator-panel");
    await panel.getByTestId("local-orchestrator-pair").click();
    const pair = page.getByRole("dialog", { name: "Pair a local surface" });
    await expect(pair).toBeVisible();
    for (const name of ["Session id", "Pair node", "Kind", "Pair app"]) {
      await expectCalmFieldFocus(pair.getByLabel(name, { exact: true }), theme);
    }
  }
});

test("empty hero, inline model picker and context meter meet WCAG 2.2 AA", async ({
  page,
}) => {
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("empty", theme));
    await page.getByRole("button", { name: /Set up with AI/ }).click();
    await expect(page.getByRole("heading", { name: "StackSpirit", level: 2 })).toBeVisible();
    await expect(page.getByRole("form", { name: "Secure server details" })).toHaveCount(0);
    await expect(page.getByTestId("context-meter")).toContainText("18%");
    await expect(page.getByTestId("usage-pill-turns")).toContainText("3 turns");
    await expectNoWcagViolations(page);

    await page.getByTestId("composer-model").click();
    await page.getByTestId("composer-model-row").click();
    const models = page.getByTestId("model-picker-popover");
    await expect(models).toBeVisible();
    await expect(models).toContainText("DeepSeek V4.1 Flash Free");
    // Every row (and its highlighted background) stays inside the panel with the
    // same inset on both sides, and the list is bounded.
    const rows = await models.evaluate((menu) => {
      const panel = menu.getBoundingClientRect();
      return [...menu.querySelectorAll(".nx-model-menu__item")].map((item) => {
        const row = item.getBoundingClientRect();
        return { leftInset: row.left - panel.left, rightInset: panel.right - row.right };
      });
    });
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      expect(row.leftInset).toBeGreaterThan(0);
      expect(row.rightInset).toBeGreaterThan(0);
      expect(Math.abs(row.rightInset - row.leftInset)).toBeLessThan(0.5);
    }
    await expectNoWcagViolations(page);
    await page.keyboard.press("Escape");

    await page.getByTestId("context-meter").click();
    const usage = page.getByRole("group", { name: "Context usage" });
    await expect(usage).toContainText("23,600 / 128,000 tokens");
    await expectNoWcagViolations(page);
    await page.keyboard.press("Escape");
  }
});

test("server chat shows the honest STACKSPIRIT gate, not a fake reply", async ({ page }) => {
  await page.goto(url("chat-server-gated"));
  await connect(page);

  const gate = page.getByTestId("chat-error");
  await expect(gate).toBeVisible();
  await expect(gate).toHaveAttribute("data-gate", "true");
  await expect(gate).toContainText("Server chat needs a newer StackSpirit on the host.");
  await expect(gate).toContainText("the app-owned SSH forward is not approved");
  await expect(page.getByTestId("session-location")).toContainText("Not connected");
  await expect(page.getByRole("textbox", { name: "Message" })).toBeDisabled();
  await expect(page.getByText(/Preview reply\./)).toHaveCount(0);
  await expectNoWcagViolations(page);
});

test("a project without a local orchestrator offers one-click Start, not Connect a provider", async ({ page }) => {
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("chat-project-not-configured", theme));
    await connect(page);
    await page.getByRole("navigation", { name: "Sessions" }).getByRole("button", { name: /^stackspirit/ }).click();
    await page.getByRole("navigation", { name: "Sessions" }).getByRole("button", { name: /^Orchestrator/ }).first().click();

    const card = page.getByTestId("start-orchestrator");
    await expect(card).toBeVisible();
    await expect(page.getByText("A capability gate is not ready")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Connect a provider" })).toHaveCount(0);
    await expectNoWcagViolations(page);

    await card.getByRole("button", { name: "Start stackspirit orchestrator" }).click();
    await expect(card).toHaveCount(0);
    await expect(page.getByRole("textbox", { name: "Message" })).toBeEnabled();
    await expectNoWcagViolations(page);
  }
});

test("connected shell, details panel and settings menu meet WCAG 2.2 AA", async ({ page }) => {
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("busy", theme));
    await connect(page);
    await expect(page.getByRole("heading", { name: "Global orchestrator", level: 1 })).toBeVisible();
    await expect(page.getByTestId("session-location")).toContainText("Local · this Mac");
    await expect(page.getByTestId("details-panel")).toHaveAttribute("aria-hidden", "true");
    await expectNoWcagViolations(page);

    await page.getByTestId("panel-toggle").click();
    await expect(page.getByTestId("details-panel")).toHaveAttribute("aria-hidden", "false");
    await expectNoWcagViolations(page);

    await page.getByTestId("settings-trigger").click();
    await expect(page.getByRole("menu", { name: "Settings" })).toBeVisible();
    await expectNoWcagViolations(page);
    await page.keyboard.press("Escape");
  }
});

test("server and workers pages meet WCAG 2.2 AA and open job details", async ({ page }) => {
  await page.goto(url("busy"));
  await connect(page);

  await page.getByTestId("health-card").click();
  await expect(page.getByRole("group", { name: "Server structure" })).toBeVisible();
  await expectNoWcagViolations(page);

  const sidebar = page.getByRole("navigation", { name: "Sessions" });
  await sidebar.getByRole("button", { name: /^stackspirit/ }).click();
  await sidebar.getByRole("button", { name: /^Workers/ }).click();
  await expect(page.getByRole("heading", { name: "stackspirit · Workers", level: 1 })).toBeVisible();
  await page.getByRole("region", { name: "Jobs" }).getByRole("button", { name: /^ss-2-desktop-shell/ }).click();
  await expect(page.getByTestId("details-panel").getByRole("heading", { name: "ss-2-desktop-shell" })).toBeVisible();
  await expectNoWcagViolations(page);
});

test("add project dialog meets WCAG 2.2 AA", async ({ page }) => {
  await page.goto(url("owner-project"));
  await connect(page);
  await page.getByRole("button", { name: "Add project" }).click();
  const dialog = page.getByRole("dialog", { name: "Add a project" });
  await dialog.getByLabel("Repository URL").fill("https://github.com/acme/billing-api.git");
  await expect(dialog.getByLabel("Project name")).toHaveValue("billing-api");
  await expect(dialog.getByLabel("Branch")).toHaveCount(0);
  await expect(dialog.getByText("StackSpirit clones the repository's default branch.")).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: /Create the chat on this Mac/ })).toBeChecked();
  await expectNoWcagViolations(page);
});

for (const theme of ["light", "dark"] as const) {
  test(`creates a folder project from the sidebar plus in the ${theme} theme`, async ({ page }) => {
    await page.goto(url("owner-project", theme));
    await connect(page);
    await page.getByRole("button", { name: "Add project" }).click();
    const dialog = page.getByRole("dialog", { name: "Add a project" });
    await dialog.getByRole("button", { name: "Folder on the server" }).click();
    await dialog.getByLabel(/Folder path on/).fill("/home/owner/code/ledger");
    await dialog.getByLabel("Project name").fill("ledger");
    await expectNoWcagViolations(page);
    await dialog.getByRole("button", { name: "Create project" }).click();
    await expect(dialog).toBeHidden();
    const sidebar = page.getByRole("navigation", { name: "Sessions" });
    await expect(sidebar.getByRole("button", { name: /^ledger/ })).toBeVisible();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("ledger");
  });
}

test("chat takeover stays absent in the preview mock and never fakes a lease", async ({
  page,
}) => {
  // The preview bridge has no STACKSPIRIT home and no attach child, so it must not offer a
  // writer action or a held chip. A deterministic eligible scenario lives in the
  // component tests; the browser flow proves the honest default only.
  for (const theme of ["light", "dark"] as const) {
    await page.goto(url("busy", theme));
    await connect(page);
    await expect(
      page.getByRole("heading", { name: "Global orchestrator", level: 1 }),
    ).toBeVisible();
    await expect(page.getByTestId("writer-control")).toHaveCount(0);
    await expect(page.getByTestId("session-writer")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Take over" })).toHaveCount(0);
    await expect(page.getByTestId("readonly-notice")).toHaveCount(0);
    await expectNoWcagViolations(page);
  }
});

test("model picker search stays inside the chat clip below the saved-server banner", async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 480 });
  await page.goto(url("fresh"));
  await page.getByRole("button", { name: "Chat with the setup assistant" }).click();
  const message = page.getByRole("textbox", { name: "Message" });
  await message.fill("hello");
  await page.keyboard.press("Enter");
  await expect(page.locator(".nx-hero")).toHaveClass(/nx-hero--docked/);
  // Docked, the saved-server banner is pinned above the clipping container.
  await expect(page.getByTestId("saved-server-card")).toBeVisible();
  await page.getByTestId("composer-model").click();
  await page.getByTestId("composer-model-row").click();
  const popover = page.getByTestId("model-picker-popover");
  await expect(popover).toBeVisible();
  const search = page.getByTestId("composer-model-search");
  const clipTop = await page.locator(".nx-chat").first().evaluate((el) => el.getBoundingClientRect().top);
  const banner = await page.getByTestId("saved-server-card").boundingBox();
  const box = await search.boundingBox();
  const pop = await popover.boundingBox();
  expect(banner).not.toBeNull();
  expect(box).not.toBeNull();
  expect(pop).not.toBeNull();
  // The popover (not just the search) sits fully inside the clip and below the banner.
  expect(pop!.y).toBeGreaterThanOrEqual(clipTop - 1);
  expect(pop!.y).toBeGreaterThanOrEqual(banner!.y + banner!.height - 1);
  expect(box!.y + box!.height).toBeLessThanOrEqual(480);
  // The search field is the topmost element at its own top edge (not covered by the banner).
  const covered = await search.evaluate((el) => {
    const r = el.getBoundingClientRect();
    const hit = document.elementFromPoint(r.left + r.width / 2, r.top + 1);
    return !(hit && (hit === el || el.contains(hit)));
  });
  expect(covered).toBe(false);
});
