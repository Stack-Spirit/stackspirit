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

async function openGlobal(page: Page, scenario: string, theme: "light" | "dark") {
  await page.goto(`/?scenario=${scenario}&theme=${theme}`);
  await page.getByTestId("sidebar-connect").click();
  await expect(
    page.getByRole("heading", { name: "Global orchestrator", level: 1 }),
  ).toBeVisible();
}

for (const theme of ["light", "dark"] as const) {
  test(`the badge names the surface and offers no second Take over (${theme})`, async ({ page }) => {
    await openGlobal(page, "owner-idle", theme);
    const banner = page.getByTestId("ownership-banner");
    await expect(banner).toContainText("Active on OpenCode · macbook");
    await expect(page.getByTestId("ownership-activity")).toHaveText("Idle");
    await expect(banner.getByRole("button")).toHaveCount(0);
    await expectNoWcagViolations(page);
  });

  test(`a running owner shows Running and no legacy takeover error (${theme})`, async ({ page }) => {
    await openGlobal(page, "owner-running", theme);
    await expect(page.getByTestId("ownership-activity")).toHaveText("Running");
    await expect(page.getByTestId("ownership-error")).toHaveCount(0);
    await expect(page.getByText(/Pair this computer as a local node/)).toHaveCount(0);
  });

  test(`no banner when StackSpirit owns the session or no owner is known (${theme})`, async ({
    page,
  }) => {
    await openGlobal(page, "owner-local", theme);
    await expect(page.getByTestId("ownership-banner")).toHaveCount(0);
    await expectNoWcagViolations(page);

    await openGlobal(page, "busy", theme);
    await expect(page.getByTestId("ownership-banner")).toHaveCount(0);
  });
}
