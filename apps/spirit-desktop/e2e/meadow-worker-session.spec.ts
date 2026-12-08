import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

import { E2E_LOCK, E2E_TIMEOUT } from "./support";

test.describe.configure({ lock: E2E_LOCK, timeout: E2E_TIMEOUT });
test.use({ contextOptions: { reducedMotion: "reduce" } });

const WCAG_TAGS = ["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"];

async function expectNoWcagViolations(page: Page) {
  const results = await new AxeBuilder({ page }).withTags(WCAG_TAGS).analyze();
  expect(
    results.violations.map((violation) => ({
      id: violation.id,
      targets: violation.nodes.map((node) => node.target.join(" ")),
    })),
  ).toEqual([]);
}

async function openWorkerPanel(page: Page, theme: "light" | "dark") {
  await page.goto(`/?scenario=busy&theme=${theme}`);
  await page.getByTestId("sidebar-connect").click();
  const sidebar = page.getByRole("navigation", { name: "Sessions" });
  await sidebar.getByRole("button", { name: /^stackspirit/ }).click();
  await sidebar.getByRole("button", { name: /^Workers/ }).click();
  await page
    .getByRole("region", { name: "Jobs" })
    .getByRole("button", { name: /^ss-2-desktop-shell/ })
    .click();
}

for (const theme of ["light", "dark"] as const) {
  test(`Open session shows the full-height embedded terminal (${theme})`, async ({ page }) => {
    await openWorkerPanel(page, theme);
    const panel = page.getByTestId("details-panel");
    await panel.getByRole("button", { name: "Open session" }).click();

    const view = page.getByTestId("worker-terminal");
    await expect(view.getByTestId("terminal-status")).toHaveText("Live · Read-only");
    await expect(view.getByTestId("terminal-slot")).toContainText("Slot #");
    await expect(view.locator(".xterm")).toBeVisible();
    // The stacked ASIF event list is gone.
    await expect(page.getByTestId("session-events")).toHaveCount(0);
    await expectNoWcagViolations(page);
  });
}
