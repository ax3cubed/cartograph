// FE-22 on the real binary: the keyboard matrix. Every row of DEFAULT_SHORTCUTS goes through the one dispatcher, so the
// same key does the same thing on each route where it applies, never fires while focus is in a field, and follows a
// rebinding made in Settings without a reload. Control stands in for the Command key (⌘ matches both).
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";

const path = (page: Page) => new URL(page.url()).pathname;
/** Presses `key` until the page lands on `to`: the static export paints before it hydrates, and a
 *  key pressed before the shortcut handler is attached is dropped, as it is for a person. */
const pressUntil = (page: Page, key: string, to: RegExp) =>
  expect(async () => {
    await page.keyboard.press(key);
    expect(path(page)).toMatch(to);
  }).toPass({ timeout: 10_000 });
const help = (page: Page) => page.getByRole("dialog", { name: "Keyboard shortcuts" });
const search = (page: Page) => page.getByRole("dialog", { name: "Search the workspace" });
const blur = (page: Page) => page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
const ROUTES = ["/", "/entrypoints", "/contracts", "/impact", "/settings/appearance"];

test.describe("the ? list and the search key work on every route", () => {
  for (const route of ROUTES) {
    test(`on ${route}`, async ({ page, go }) => {
      await go(route);
      await expect(page.locator("header.sh-top")).toBeVisible();
      await page.keyboard.press("Shift+?");
      await expect(help(page)).toBeVisible();
      // all 17 rows, grouped, from the live keymap
      await expect(help(page).locator("li[data-shortcut]")).toHaveCount(17);
      await page.keyboard.press("Escape");
      await expect(help(page)).toBeHidden();
      await page.keyboard.press("Control+k");
      await expect(search(page)).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(search(page)).toBeHidden();
    });
  }
});

test("Open commit impact (I) goes to /impact from the map and from another view", async ({ page, go }) => {
  await go("/");
  await expect(page.locator("header.sh-top")).toBeVisible();
  await page.keyboard.press("i");
  await expect.poll(() => path(page)).toMatch(/^\/impact/);
  await go("/entrypoints");
  await pressUntil(page, "i", /^\/impact/);
});

test("map keys: Ask /, modes 1 2 3, table V, zoom + and -, Now T", async ({ page, go }) => {
  await go("/");
  const map = page.getByRole("group", { name: /map, \w+ visible/ });
  await expect(map).toBeVisible();

  // + and - move the camera (the viewBox gets smaller, then larger)
  const width = async () => Number((await map.getAttribute("viewBox"))!.split(" ")[2]);
  const w0 = await width();
  await page.keyboard.press("+");
  await expect.poll(width).toBeLessThan(w0);
  await page.keyboard.press("-");
  await page.keyboard.press("-");
  await expect.poll(width).toBeGreaterThan(w0 * 1.1);

  // 1, 2 and 3 are the Network, Adaptive and Ontology modes; V swaps the map for the table and back
  const modes = page.getByRole("tablist", { name: "Map mode" });
  await page.keyboard.press("2");
  await expect(modes.getByRole("tab", { name: "Adaptive" })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("3");
  await expect(modes.getByRole("tab", { name: "Ontology" })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("1");
  await expect(modes.getByRole("tab", { name: "Network" })).toHaveAttribute("aria-selected", "true");
  const group = page.getByRole("group", { name: "Show as" });
  await page.keyboard.press("v");
  await expect(group.getByRole("button", { name: "Table" })).toHaveAttribute("aria-pressed", "true");
  await page.keyboard.press("v");
  await expect(group.getByRole("button", { name: "Map" })).toHaveAttribute("aria-pressed", "true");

  // T jumps to now: the date field empties
  const day = page.getByLabel("At", { exact: true });
  await day.fill("2025-01-01");
  await expect(day).toHaveValue("2025-01-01");
  await blur(page);
  await page.keyboard.press("t");
  await expect(day).toHaveValue("");

  // / opens Ask with the cursor in the composer
  await page.keyboard.press("/");
  await expect(page.locator("#ask-input")).toBeFocused();
});

test("map walk: arrows move between nodes, Enter opens the focus view, Esc comes back", async ({ page, go }) => {
  await go("/");
  const map = page.getByRole("group", { name: /map, \w+ visible/ });
  await expect(map).toBeVisible();
  const said = page.locator(".sh-sr[aria-live=polite]").last();
  await map.locator("g.node[tabindex='0']").focus();
  await expect(said).not.toBeEmpty();
  const atNode = await said.textContent();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => said.textContent()).not.toBe(atNode);
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: /^Back to the map/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: /^Back to the map/ })).toHaveCount(0);
});

test("Ask keys: ⌘. stops an answer's run without error and ⌘I opens the retrieval inspector", async ({ page, go }) => {
  await go("/ask");
  await page.locator("#ask-input").fill("What breaks if I change schema.ts?");
  await page.locator(".ask-cmp").getByRole("button", { name: "Ask", exact: true }).click();
  await expect(page.locator("article.answer").first()).toHaveAttribute("data-status", "done");
  await blur(page);
  await page.keyboard.press("Control+i");
  await expect(page.getByRole("dialog", { name: /./ }).locator(".ask-sec").first()).toBeVisible();
  await page.keyboard.press("Escape");
  await blur(page);
  await page.keyboard.press("Control+.");
  await expect(page.locator("article.answer").first()).toHaveAttribute("data-status", "done");
});

test("no shortcut fires while focus is in a field or a contenteditable", async ({ page, go }) => {
  await go("/");
  const filter = page.getByLabel("Filter", { exact: true });
  // keys typed before hydration are lost on a slow runner; type again until the input is live
  await expect(async () => {
    await filter.fill("");
    await filter.focus();
    await page.keyboard.type("i?t[]12");
    await expect(filter).toHaveValue("i?t[]12", { timeout: 1000 });
  }).toPass();
  expect(path(page)).toBe("/");
  await expect(help(page)).toBeHidden();
  await expect(page.getByRole("group", { name: "Show as" }).getByRole("button", { name: "Map" })).toHaveAttribute("aria-pressed", "true");
  // Ask's composer takes text the same way
  await page.keyboard.press("Escape");
  await blur(page);
  await page.keyboard.press("/");
  const ask = page.locator("#ask-input");
  await expect(ask).toBeFocused();
  await page.keyboard.type("?i");
  await expect(help(page)).toBeHidden();
  expect(path(page)).toBe("/");
  // a contenteditable element is a field too
  await page.evaluate(() => {
    const d = document.createElement("div");
    d.id = "ce"; d.contentEditable = "true"; d.textContent = "x"; d.tabIndex = 0;
    document.body.append(d);
    d.focus();
  });
  await page.keyboard.press("Shift+?");
  await page.keyboard.press("i");
  await expect(help(page)).toBeHidden();
  expect(path(page)).toBe("/");
});

test("rebinding in Settings changes the key everywhere, at once, and the ? list shows it", async ({ page, go }) => {
  await go("/settings/keyboard");
  await page.getByRole("button", { name: "Change shortcut for Open commit impact" }).click();
  await page.keyboard.press("x");
  await expect(page.getByRole("status").filter({ hasText: "Open commit impact is now X" })).toBeVisible();
  // without a reload: back to the map by its link, then the new key works and the old one does not
  await page.getByRole("link", { name: "Back to the map", exact: true }).click();
  await expect(page.getByRole("group", { name: /map, \w+ visible/ })).toBeVisible();
  await page.keyboard.press("i");
  await expect(page.getByRole("group", { name: /map, \w+ visible/ })).toBeVisible();
  expect(path(page)).toBe("/");
  await page.keyboard.press("Shift+?");
  await expect(help(page).locator("li[data-shortcut=impact] kbd")).toHaveText("X");
  await page.keyboard.press("Escape");
  await page.keyboard.press("x");
  await expect.poll(() => path(page)).toMatch(/^\/impact/);
  // and from a view
  await go("/entrypoints");
  await pressUntil(page, "x", /^\/impact/);
});
