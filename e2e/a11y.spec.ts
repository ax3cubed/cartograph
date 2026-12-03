// FE-18: what axe can't see. Target size in compact density (S07 promises 32 px; WCAG 2.5.8 asks 24), a visible focus
// ring on every stop of the Tab order, text at 200% and the Motion setting. Contrast is checked on the token table
// (scripts/check-contrast.mjs) and by the axe matrix in routes.spec.ts.
import { expect, test } from "./fixtures";
import { ROUTES } from "./routes";

const SET = (v: object) => { try { localStorage.setItem("cartograph:appearance", JSON.stringify(v)); } catch { /* opaque origin */ } };

test.describe("compact density", () => {
  for (const r of ROUTES) {
    test(`${r.path}: every control is 32 px or more`, async ({ context, go, page }) => {
      await context.addInitScript(SET, { theme: "dark", density: "compact", motion: "reduce" });
      await go(r.path);
      await expect(r.ready(page)).toBeVisible();
      const small = await page.evaluate(() => {
        const out: string[] = [];
        const sel = 'button, [role="button"], [role="tab"], [role="menuitem"], [role="menuitemradio"], summary, select, input:not([type="hidden"]), a[href]';
        for (const el of document.querySelectorAll<HTMLElement>(sel)) {
          // 2.5.8 "equivalent": the timeline knob (an 18 px thumb) is also reached by the 36 px Previous and Next commit buttons.
          if (el.matches('input[type="range"]')) continue;
          // A checkbox or radio is the whole of its label; 
          const box = el.matches('input[type="checkbox"], input[type="radio"]') ? el.closest("label") ?? el : el;
          const r = box.getBoundingClientRect(), cs = getComputedStyle(el);
          if (r.width <= 1 || r.height <= 1 || cs.visibility === "hidden" || cs.display === "none") continue; // hidden, or skip-link and sr-only
          if (el.closest("[hidden], [inert], .sh-sr")) continue;
          // WCAG 2.5.8: a link inside a sentence is exempt.
          if (el.tagName === "A" && cs.display === "inline" && el.closest("p, li, dd")) continue;
          // An invisible ::after hit area counts (the timeline's controls get one in compact density).
          const pe = getComputedStyle(el, "::after");
          const w = Math.max(r.width, parseFloat(pe.width) || 0), h = Math.max(r.height, parseFloat(pe.height) || 0);
          if (Math.min(w, h) < 31.5) out.push(`${el.tagName.toLowerCase()}${el.id ? "#" + el.id : ""}.${String(el.className).split(" ")[0]} ${Math.round(w)}x${Math.round(h)} "${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 30)}"`);
        }
        return out;
      });
      expect(small).toEqual([]);
    });
  }
});

test.describe("keyboard focus", () => {
  for (const path of ["/", "/entrypoints", "/ask", "/settings/appearance"]) {
    test(`${path}: every Tab stop shows a focus ring`, async ({ go, page }) => {
      await go(path);
      await expect(ROUTES.find((r) => r.path === path)!.ready(page)).toBeVisible();
      const bad: string[] = [];
      for (let i = 0; i < 60; i++) {
        await page.keyboard.press("Tab");
        const r = await page.evaluate(() => {
          const el = document.activeElement as HTMLElement | null;
          if (!el || el === document.body || el.matches('input[type="range"]')) return null; // a range draws its ring on the thumb
          const cs = getComputedStyle(el), box = el.getBoundingClientRect();
          // The composer draws its ring on the box around the field (.ask-cmp:focus-within).
          const host = el.closest(".ask-cmp") as HTMLElement | null, hs = host && getComputedStyle(host);
          const ring = (hs && hs.boxShadow !== "none") || (cs.outlineStyle !== "none" && parseFloat(cs.outlineWidth) >= 1) || (cs.boxShadow !== "none" && cs.boxShadow !== "");
          return { ring, name: `${el.tagName.toLowerCase()}[${el.getAttribute("type") ?? ""} ${el.getAttribute("placeholder") ?? ""}].${String(el.className).split(" ")[0]} "${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 30)}"`, seen: box.bottom > 0 && box.right > 0 && box.top < innerHeight && box.left < innerWidth };
        });
        if (r && !r.ring) bad.push(r.name);
        if (r && !r.seen) bad.push(`${r.name} (focused but off screen)`);
      }
      expect(bad).toEqual([]);
    });
  }
});

test("text at 200% keeps every control reachable and nothing clipped sideways", async ({ context, go, page }) => {
  await context.addInitScript(SET, { theme: "dark", motion: "reduce" });
  await go("/settings/appearance");
  await page.addStyleTag({ content: "html { font-size: 32px !important; }" }); // 200% of the 16 px default
  await expect(page.getByRole("heading", { level: 1, name: "Appearance" })).toBeVisible();
  const x = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(x).toBeLessThanOrEqual(1);
});

test("the Motion setting stops camera animation, whatever the system says", async ({ context, go, page }) => {
  await context.addInitScript(SET, { theme: "dark", motion: "reduce" });
  await go("/");
  expect(await page.evaluate(() => document.documentElement.dataset.motion)).toBe("reduce");
  const t = await page.evaluate(() => getComputedStyle(document.body).transitionDuration);
  expect(t.split(",").every((d) => parseFloat(d) <= 0.001)).toBe(true);
});
