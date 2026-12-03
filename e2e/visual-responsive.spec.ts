// FE-19 visual regression at the roadmap's two sizes: a phone (390 x 844) and a tablet (820 x 1180), dark theme.
// Same rules as visual.spec.ts: only in the pinned container (`pnpm test:e2e --visual`), baselines in e2e/__screenshots__.
import { expect, test } from "./fixtures";
import { ROUTES } from "./routes";

test.skip(!process.env.PW_REMOTE, "screenshots run only in the pinned container: pnpm test:e2e --visual");

const VOLATILE = [".sh-is", ".sh-bell", ".fr-list span", ".set-ed-facts dd", ".set-note > .set-mono", ".set-idx-state .set-note", ".set-conn-name small", ".set-idx-runs li:not([aria-hidden]) > span:nth-child(-n+2)"];
const TODAY = new Date("2026-11-20T12:00:00Z");

for (const size of [{ width: 390, height: 844 }, { width: 820, height: 1180 }]) {
  test.describe(`${size.width} x ${size.height}`, () => {
    test.use({ viewport: size });
    test.beforeEach(async ({ context, page }) => {
      await context.addInitScript(() => localStorage.setItem("cartograph:appearance", JSON.stringify({ theme: "dark", motion: "reduce" })));
      await page.clock.setFixedTime(TODAY);
    });
    for (const r of ROUTES) {
      test(r.name, async ({ page, go }) => {
        await go(r.path);
        // below 900 the map route opens as its table; the map is one tab away (shot as map-map)
        await expect(r.path === "/" ? page.locator(".lm-tbox") : r.ready(page)).toBeVisible();
        await page.evaluate(() => document.fonts.ready);
        await expect(page).toHaveScreenshot(`${r.name}-${size.width}-dark.png`, { mask: VOLATILE.map((s) => page.locator(s)) });
      });
    }
    test("map-map", async ({ page, go }) => {
      await go("/");
      await page.getByRole("button", { name: "Map", exact: true }).click();
      await expect(page.locator("svg.lm-svg")).toBeVisible();
      await page.evaluate(() => document.fonts.ready);
      await expect(page).toHaveScreenshot(`map-map-${size.width}-dark.png`, { mask: VOLATILE.map((s) => page.locator(s)) });
    });
  });
}
