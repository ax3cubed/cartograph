// HD-05 journeys that work on today's binary. Each runs in Chromium, Firefox and WebKit.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, open, serve, test } from "./fixtures";

// FE-12's done-when: "find what billing depends on, as of <a past date>" with no pointer. In the northwind fixture,
// charge.ts imported only the Stripe adapter until 17 June 2025, when it began publishing payment events.
test("table-only keyboard journey: what billing's charge depends on, as of 1 June 2025", async ({ page, go, browserName }) => {
  // WebKit on macOS moves Tab between text fields only, as Safari does by default; Option+Tab reaches everything.
  const TAB = browserName === "webkit" && process.platform === "darwin" ? "Alt+Tab" : "Tab";
  await go("/");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  const tabTo = async (what: string, is: () => Promise<boolean>) => {
    for (let i = 0; i < 40 && !(await is()); i++) await page.keyboard.press(TAB);
    expect(await is(), `Tab reaches ${what}`).toBe(true);
  };
  const date = page.getByRole("textbox", { name: "At" });
  await tabTo("the date", () => date.evaluate((e) => e === document.activeElement));
  await date.fill("2025-06-01");
  await expect(page.locator("#lm-at-note")).toContainText("at commit");
  const table = page.getByRole("button", { name: "Table", exact: true });
  await tabTo("Map | Table", () => table.evaluate((e) => e === document.activeElement));
  await page.keyboard.press("Enter");
  await expect(table).toHaveAttribute("aria-pressed", "true");
  const filter = page.getByRole("searchbox", { name: "Filter" });
  for (let i = 0; i < 12 && !(await filter.evaluate((e) => e === document.activeElement)); i++) await page.keyboard.press(`Shift+${TAB}`);
  await page.keyboard.type("billing");
  await expect(page.getByRole("table", { name: "Files" })).toHaveAttribute("aria-rowcount", "5"); // header + 4 files
  await tabTo("the first row", () => page.evaluate(() => document.activeElement?.tagName === "TR"));
  for (let i = 0; i < 10 && !(await page.evaluate(() => document.activeElement?.textContent?.includes("charge.ts"))); i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  const panel = page.getByRole("complementary", { name: "Selected file" });
  await expect(panel).toBeFocused();
  await expect(panel.locator("section").first()).toContainText("Imports 1");
  await expect(panel.locator("section").first()).toContainText("billing-service/src/payments/stripeAdapter.ts");
  // Escape closes the details and gives focus back to the row.
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(page.locator("tr:focus")).toContainText("charge.ts");
});

test("keyboard walk on the map: arrows between nodes and lines, Enter opens the focus view, Escape goes back, each said aloud", async ({ page, go }) => {
  await go("/");
  // Focus only once the map has drawn: focusing an empty map announces nothing (WebKit on CI).
  const map = page.getByRole("group", { name: /Network map, \w+ visible/ });
  await expect(map.locator("g.node").first()).toBeVisible();
  const said = page.locator(".mm p.sh-sr[aria-live=polite]");
  // the nodes are one tab stop
  await map.locator("g.node[tabindex='0']").focus();
  await expect(said).toHaveText(/^(workspace|service) \S+/);
  const first = await said.textContent();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => said.textContent()).not.toBe(first);
  // Enter on a service opens its focus view; Escape comes back to the map
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: /^Back to the map/ })).toBeVisible();
  await expect(page.getByRole("group", { name: /Links of / })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("group", { name: /Network map/ })).toBeVisible();
});

test("the table lists what the map draws, under the same filter and date", async ({ page, go }) => {
  await go("/#lod=file");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  const note = page.locator("#lm-at-note");
  await page.getByRole("searchbox", { name: "Filter" }).fill("shared");
  // the filter lights the files it matches and dims the rest; the table lists the lit ones
  const lit = page.locator("svg.lm-svg g.node.k-file:not(.is-dim)");
  await expect(lit.first()).toBeVisible();
  const drawn = await lit.evaluateAll((ns) => ns.length);
  expect(drawn).toBeGreaterThan(0);
  await page.getByRole("button", { name: "Table", exact: true }).click();
  const rows = await page.getByRole("table", { name: "Files" }).locator("tbody tr[data-k] td:first-child").allTextContents();
  expect(rows.length).toBe(drawn);
  expect(rows.every((r) => r.includes("shared"))).toBe(true);
  const lines = Number((await note.textContent())!.match(/(\d+) import links?/)![1]);
  await page.getByRole("button", { name: /^Links/ }).click();
  await expect(page.getByRole("table", { name: "Import links" })).toHaveAttribute("aria-rowcount", String(lines + 1)); // and a header row
});

// First run to map: an empty data folder shows the welcome screen; adding a folder with one git repository builds the
// first index, and the map then shows its files. Then a commit made while the map is open reaches it.
test("first run: add a workspace, build the first index, see it on the map, sync while open", async ({ page }) => {
  const s = await serve(false);
  try {
    const repo = join(s.home, "shop");
    mkdirSync(join(repo, "src"), { recursive: true });
    writeFileSync(join(repo, "src/a.ts"), 'import { b } from "./b";\nexport const a = b;\n');
    writeFileSync(join(repo, "src/b.ts"), "export const b = 1;\n");
    const git = (...a: string[]) => execFileSync("git", ["-C", repo, ...a], { env: { ...process.env, HOME: s.home, GIT_AUTHOR_NAME: "e2e", GIT_AUTHOR_EMAIL: "e2e@localhost", GIT_COMMITTER_NAME: "e2e", GIT_COMMITTER_EMAIL: "e2e@localhost" } });
    git("init", "-q", "-b", "main"); git("add", "."); git("commit", "-q", "-m", "first");

    await open(page, s, "/");
    await expect(page).toHaveURL(/\/welcome$/);
    await page.getByRole("link", { name: "Add a workspace" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "Pick a folder or workspace file" })).toBeVisible();
    await page.getByRole("textbox", { name: "Folder or workspace file" }).fill("~/shop");
    await page.getByRole("button", { name: "Find repositories" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "1 repository found in 1 folder" })).toBeVisible();
    await page.getByRole("button", { name: "Continue to services" }).click();
    await page.getByRole("button", { name: "Build the first index" }).click();
    await expect(page.getByRole("heading", { level: 1, name: "shop is indexed" })).toBeVisible({ timeout: 30_000 });
    await page.getByRole("button", { name: "Open the map" }).click();
    await expect(page.locator("#lm-at-note")).toContainText("1 import link");

    // Sync while open: a new commit is noticed, synced in the background, and the open map updates by itself.
    writeFileSync(join(repo, "src/c.ts"), 'import { b } from "./b";\nexport const c = b;\n');
    git("add", "."); git("commit", "-q", "-m", "second");
    await expect(page.locator("#lm-at-note")).toContainText("2 import links", { timeout: 30_000 });
  } finally {
    await s.stop();
  }
});
