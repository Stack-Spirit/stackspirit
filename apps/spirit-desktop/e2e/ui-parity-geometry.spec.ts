import { expect, test, type Locator, type Page } from "@playwright/test";

import { E2E_LOCK, E2E_TIMEOUT } from "./support";

// UI parity check (ui-8). Asserts the geometry recorded in docs/UI-PARITY-AUDIT.md against the
// MockBridge build in both Meadow themes, headless and software rendered, so it runs in CI.
// Reference numbers come from the DeepSeek Harness web app measured with headless Chromium at
// 1280x800 (audit section 6). Geometry is theme independent, so every assertion runs per theme.

test.describe.configure({ lock: E2E_LOCK, timeout: E2E_TIMEOUT });
test.use({
  viewport: { width: 1280, height: 800 },
  contextOptions: { reducedMotion: "reduce" },
});

const THEMES = ["light", "dark"] as const;
const TOL = 1; // px; sub-pixel layout and font metrics

/** Reference geometry (DeepSeek Harness) and the StackSpirit decision for each value. */
const GEO = {
  sidebarWidth: 280, // ref: 280 (border at x=279)
  navRowHeight: 32, // ref: panelRow 32
  navRowPitch: 34, // ref: 122/156/190
  seatHeight: 28, // ref: seat / model trigger 28
  sendSize: 32, // ref: primary (send) 32x32
  chevron: 14, // StackSpirit token --ui-chevron
  menuMinWidth: 240, // ref: .menu width 240 (min 240, max 420)
  menuMaxWidth: 420,
  menuMaxHeight: 360, // ref: max-height 360
  menuRowHeight: 34, // ref: Menu row min-height 34
  menuGap: 8, // ref: popover sits 8px above the trigger
  toolbarHeight: 44, // StackSpirit --ui-toolbar-h
  twoLineRowHeight: 54, // row-h 34 + 20
} as const;

async function box(locator: Locator) {
  const b = await locator.boundingBox();
  if (!b) throw new Error("element has no box");
  return b;
}

async function connect(page: Page, theme: "light" | "dark") {
  await page.goto(`/?scenario=busy&theme=${theme}`);
  await page.getByTestId("sidebar-connect").click();
  await expect(page.getByTestId("health-card")).toBeVisible();
}

for (const theme of THEMES) {
  test.describe(`ui parity geometry (${theme})`, () => {
    test("theme attribute is applied and the page background differs per theme", async ({
      page,
    }) => {
      await page.goto(`/?scenario=busy&theme=${theme}`);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
      const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
      // Light canvas is bright, dark canvas is dark (Meadow roles, no new hue).
      const lum = bg.match(/\d+/g)!.slice(0, 3).map(Number).reduce((a, c) => a + c, 0) / 3;
      if (theme === "light") expect(lum).toBeGreaterThan(200);
      else expect(lum).toBeLessThan(60);
    });

    test("shell: sidebar width, nav row height and pitch", async ({ page }) => {
      await page.goto(`/?scenario=busy&theme=${theme}`);
      const side = page.locator(".nx-side");
      expect((await box(side)).width).toBeCloseTo(GEO.sidebarWidth, 0);
      const rows = page.locator(".nx-side .nx-row-item");
      expect(await rows.count()).toBeGreaterThanOrEqual(2);
      const a = await box(rows.nth(0));
      const b = await box(rows.nth(1));
      expect(Math.abs(a.height - GEO.navRowHeight)).toBeLessThanOrEqual(TOL);
      expect(Math.abs(b.y - a.y - GEO.navRowPitch)).toBeLessThanOrEqual(TOL);
    });

    test("shell: page header is one toolbar row", async ({ page }) => {
      await connect(page, theme);
      await page.getByTestId("nav-local-chat").click();
      const head = page.locator(".nx-chat-head");
      const hb = await box(head);
      expect(Math.abs(hb.height - GEO.toolbarHeight)).toBeLessThanOrEqual(TOL);
      expect(await head.locator(".ui-toolbar").count()).toBe(1);
      // Header starts at the sidebar edge and spans the content column.
      expect(Math.abs(hb.x - GEO.sidebarWidth)).toBeLessThanOrEqual(TOL);
    });

    test("composer: seat height, chevron size and send button", async ({ page }) => {
      await connect(page, theme);
      await page.getByTestId("nav-local-chat").click();
      const seat = page.getByTestId("composer-model");
      const sb = await box(seat);
      expect(Math.abs(sb.height - GEO.seatHeight)).toBeLessThanOrEqual(TOL);
      const chev = await box(seat.locator("svg").last());
      expect(Math.abs(chev.width - GEO.chevron)).toBeLessThanOrEqual(TOL);
      // Chevron is the trailing glyph inside the chip: right edge within the chip padding.
      expect(chev.x + chev.width).toBeLessThanOrEqual(sb.x + sb.width);
      expect(sb.x + sb.width - (chev.x + chev.width)).toBeLessThanOrEqual(8);
      const send = await box(page.getByRole("button", { name: "Send" }));
      expect(Math.abs(send.width - GEO.sendSize)).toBeLessThanOrEqual(TOL);
      expect(Math.abs(send.height - GEO.sendSize)).toBeLessThanOrEqual(TOL);
    });

    test("composer popover: width envelope, max height, row height, chevron, placement", async ({
      page,
    }) => {
      await connect(page, theme);
      await page.getByTestId("nav-local-chat").click();
      const seat = page.getByTestId("composer-model");
      const sb = await box(seat);
      await seat.click();
      const pop = page.getByTestId("model-picker-popover");
      await expect(pop).toBeVisible();
      const pb = await box(pop);
      expect(pb.width).toBeGreaterThanOrEqual(GEO.menuMinWidth - TOL);
      expect(pb.width).toBeLessThanOrEqual(GEO.menuMaxWidth + TOL);
      expect(pb.height).toBeLessThanOrEqual(GEO.menuMaxHeight + TOL);
      // Opens above the trigger with the reference 8px gap.
      expect(Math.abs(sb.y - (pb.y + pb.height) - GEO.menuGap)).toBeLessThanOrEqual(TOL);
      const items = pop.locator(".ui-menu-item");
      expect(await items.count()).toBeGreaterThanOrEqual(2);
      for (let i = 0; i < (await items.count()); i++) {
        const r = await box(items.nth(i));
        expect(Math.abs(r.height - GEO.menuRowHeight)).toBeLessThanOrEqual(TOL);
        // Every row is full width of the popover content box and has its chevron inside it.
        const c = await box(items.nth(i).locator(".ui-menu-item__chevron"));
        expect(Math.abs(c.width - GEO.chevron)).toBeLessThanOrEqual(TOL);
        expect(c.x + c.width).toBeLessThanOrEqual(r.x + r.width);
        expect(r.x + r.width - (c.x + c.width)).toBeLessThanOrEqual(12);
      }
      // Rows share one left edge (same inset) and one right edge.
      const first = await box(items.nth(0));
      const second = await box(items.nth(1));
      expect(Math.abs(first.x - second.x)).toBeLessThanOrEqual(TOL);
      expect(Math.abs(first.width - second.width)).toBeLessThanOrEqual(TOL);
    });

    test("fleet/jobs: toolbar and fixed two-line row heights", async ({ page }) => {
      await connect(page, theme);
      const side = page.getByRole("navigation", { name: "Sessions" });
      await side.getByRole("button", { name: /^stackspirit/ }).click();
      await side.getByRole("button", { name: /^Workers/ }).click();
      const rows = page.locator(".ui-row");
      await expect(rows.first()).toBeVisible();
      const toolbars = page.locator(".ui-toolbar");
      for (let i = 0; i < (await toolbars.count()); i++) {
        expect(Math.abs((await box(toolbars.nth(i))).height - GEO.toolbarHeight)).toBeLessThanOrEqual(
          TOL,
        );
      }
      const n = Math.min(await rows.count(), 6);
      expect(n).toBeGreaterThan(0);
      const heights = new Set<number>();
      for (let i = 0; i < n; i++) {
        const h = Math.round((await box(rows.nth(i))).height);
        heights.add(h);
        expect(Math.abs(h - GEO.twoLineRowHeight)).toBeLessThanOrEqual(TOL);
      }
      expect(heights.size).toBe(1); // fixed height, not irregular
      // The rows live in a bounded scroll region, not the page.
      expect(await page.locator(".ui-scroll").count()).toBeGreaterThan(0);
    });

    test("focus ring: composer seat shows a visible 2px ring on keyboard focus", async ({
      page,
    }) => {
      await connect(page, theme);
      await page.getByTestId("nav-local-chat").click();
      // A key press switches Chromium to keyboard modality so :focus-visible applies.
      await page.keyboard.press("Shift");
      const seat = page.getByTestId("composer-model");
      await seat.focus();
      await expect(seat).toBeFocused();
      const ring = await seat.evaluate((el) => {
        const s = getComputedStyle(el);
        return { outlineW: s.outlineWidth, outlineStyle: s.outlineStyle, shadow: s.boxShadow };
      });
      const visible =
        (ring.outlineStyle !== "none" && parseFloat(ring.outlineW) >= 2) ||
        /\b2px\b/.test(ring.shadow);
      expect(visible).toBe(true);
    });
  });
}
