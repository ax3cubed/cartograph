// FE-19 (boards I6, O2): every route reflows at the sizes the roadmap names, with no horizontal scroll, and the
// controls a person needs stay on screen. 320 is the WCAG reflow width (1.4.10); 390 and 820 are a phone and a tablet.
import type { Locator, Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { ROUTES } from "./routes";

const SIZES = [
  { width: 320, height: 640 },
  { width: 390, height: 844 },
  { width: 820, height: 1180 },
] as const;

/** How far the page reaches past the window's right edge, in CSS pixels. */
const overflow = (page: Page) => page.evaluate(() => Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) - window.innerWidth);
const inView = async (page: Page, el: Locator) => {
  const b = await el.boundingBox();
  const vp = page.viewportSize()!;
  expect(b, "control has a box").not.toBeNull();
  expect(b!.x).toBeGreaterThanOrEqual(-0.5);
  expect(b!.y).toBeGreaterThanOrEqual(-0.5);
  expect(b!.x + b!.width).toBeLessThanOrEqual(vp.width + 0.5);
  expect(b!.y + b!.height).toBeLessThanOrEqual(vp.height + 0.5);
};

for (const size of SIZES) {
  test.describe(`at ${size.width} x ${size.height}`, () => {
    test.use({ viewport: { width: size.width, height: size.height } });

    for (const r of ROUTES) {
      test(`${r.path} has no horizontal scroll`, async ({ page, go }) => {
        await go(r.path);
        await expect(r.path === "/" && size.width <= 900 ? page.locator(".lm-tbox") : r.ready(page)).toBeVisible();
        await page.evaluate(() => document.fonts.ready);
        expect(await overflow(page)).toBeLessThanOrEqual(0);
      });
    }

    test("the map opens as a table, with the map one tab away", async ({ page, go }) => {
      test.skip(size.width > 900, "wide screens open on the map");
      await go("/");
      const table = page.getByRole("button", { name: "Table", exact: true }), map = page.getByRole("button", { name: "Map", exact: true });
      await expect(table).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("svg.lm-svg")).toHaveCount(0);
      await inView(page, table);
      await inView(page, map);
      await map.click();
      await expect(page.locator("svg.lm-svg")).toBeVisible();
      expect(await overflow(page)).toBeLessThanOrEqual(0);
    });

    test("the header, the timeline and Ask are reachable", async ({ page, go, context }) => {
      await context.addInitScript(() => localStorage.setItem("cartograph:ask", JSON.stringify({ mode: "floating", float: "min", threads: [] })));
      await go("/");
      await expect(page.locator(".lm")).toBeVisible();
      await inView(page, page.getByRole("button", { name: /^Search/ }));
      await inView(page, page.getByRole("link", { name: "Settings" }));
      if (size.width <= 600) await inView(page, page.locator(".sh-tabsel select"));
      else await inView(page, page.getByRole("link", { name: "Entrypoints", exact: true }));
      // the timeline keeps its overview strip
      await expect(page.locator(".tl-strip")).toBeVisible();
      await inView(page, page.locator(".tl-strip"));
      const launch = page.getByRole("button", { name: "Open Cartograph AI" });
      await inView(page, launch);
      await launch.click();
      const panel = page.getByRole("dialog", { name: "Cartograph AI" });
      await expect(panel).toBeVisible();
      await inView(page, panel.locator("#ask-input"));
      await inView(page, panel.getByRole("button", { name: "Close" }));
      await inView(page, panel.getByRole("button", { name: "Minimise" }));
      // below 900 it takes the whole screen in place of floating
      const box = (await panel.boundingBox())!;
      if (size.width <= 900) expect([box.x, box.y, box.width, box.height]).toEqual([0, 0, size.width, size.height]);
      expect(await overflow(page)).toBeLessThanOrEqual(0);
      await panel.getByRole("button", { name: "Minimise" }).click();
      await expect(launch).toBeVisible();
    });

    test("settings stack to one column", async ({ page, go }) => {
      test.skip(size.width > 900, "the settings rail stays on wide screens");
      await go("/settings/appearance");
      await expect(page.getByRole("heading", { level: 1, name: "Appearance" })).toBeVisible();
      const main = (await page.locator(".sh-settings > main").boundingBox())!;
      expect(main.width).toBeGreaterThanOrEqual(size.width - 1);
    });
  });
}
