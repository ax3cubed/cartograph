// AI-05 end to end on the real binary with no model set up: the Ask panel asks the Rust run API, streams its events,
// follows the composer contract ("@" from the search endpoint, "/" from the commands endpoint), stops with DELETE and
// reattaches after a dropped connection or a reload (ruling N8). Each state runs in both themes with axe.
import AxeBuilder from "@axe-core/playwright";
import type { Locator, Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { WCAG } from "./routes";

const THEMES = ["dark", "light"] as const;
const QUESTION = "What breaks if I change schema.ts?";
const input = (page: Page) => page.locator("#ask-input");
const send = (scope: Page | Locator) => scope.locator(".ask-cmp").getByRole("button", { name: "Ask", exact: true });
const answers = (page: Page) => page.locator("article.answer");
const scan = async (page: Page) =>
  (await new AxeBuilder({ page }).withTags(WCAG).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
/** Firefox's content process sometimes crashes while axe's script is evaluated (see routes.spec.ts): run the scan once more. */
const violations = async (page: Page, reopen: (p: Page) => Promise<void>) => {
  try { return await scan(page); } catch (e) {
    if (!/Page crashed/.test(String(e))) throw e;
    const fresh = await page.context().newPage();
    await reopen(fresh);
    return scan(fresh);
  }
};
const ask = async (page: Page, text: string) => {
  await input(page).fill(text);
  await send(page).click();
};

for (const theme of THEMES) {
  test.describe(`Ask with no model, ${theme}`, () => {
    test.beforeEach(async ({ context }) => {
      await context.addInitScript((t) => localStorage.setItem("cartograph:appearance", JSON.stringify({ theme: t, motion: "reduce" })), theme);
    });

    test("a question streams the engine's answer with checked citations, and no key is anywhere", async ({ page, go }) => {
      await go("/ask");
      await expect(page.getByRole("heading", { level: 1, name: "Ask" })).toBeAttached();
      await ask(page, QUESTION);
      const a = answers(page).first();
      await expect(a).toHaveAttribute("data-status", "done");
      await expect(a.getByRole("heading", { level: 3 })).toContainText("schema.ts");
      await expect(a.locator(".ask-by-name")).toHaveText("Answered from the map");
      await expect(a.locator(".ask-text").first()).not.toBeEmpty();
      // A citation is the one way into the map, and it comes from the server's handle table.
      const cite = a.locator("a.ask-cite").first();
      await expect(cite).toHaveAttribute("href", /^\/#focus=.+&back=\/ask$/);
      await expect(page.getByRole("group", { name: "Evidence on the map" })).toBeVisible();
      // The engine's answer lost no sentence, so there is no removal notice.
      await expect(a.locator(".ask-dropped")).toHaveCount(0);
      // Nothing in this browser holds a key, and the page's text is text.
      const stored = await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }));
      expect(stored).not.toMatch(/apiKey|api_key|"keys"|baseUrl/);
      expect(await page.locator("article.answer [dangerouslysetinnerhtml], article.answer script").count()).toBe(0);
      expect(await violations(page, async (p) => { await go("/ask", p); })).toEqual([]);
    });

    test("sentences the checker removed are counted below the answer, never shown", async ({ page, go }) => {
      let label = "";
      await page.route("**/ask/runs", async (route) => {
        // The server says two sentences were removed, one over a citation that fell and one that cited nothing:
        // the stats of the done event carry the counts and the citation.
        const full = await route.fetch();
        const body = (await full.text()).replace(/^data: (\{"status":"done".*)$/m, (_, json) => {
          const done = JSON.parse(json);
          const h = done.stats.handles[0];
          label = h.label;
          Object.assign(done.stats, {
            kept: 5, removed: 2, uncited: 1,
            dropped: [{ handle: h.handle, why: "that citation is not true on the date asked about" }],
          });
          return `data: ${JSON.stringify(done)}`;
        });
        await route.fulfill({ response: full, body });
      });
      await go("/ask");
      await ask(page, QUESTION);
      const a = answers(page).first();
      await expect(a).toHaveAttribute("data-status", "done");
      // Board G13: the notice names the citation, struck through, and why it fell.
      const note = a.locator(".ask-dropped");
      await expect(note).toHaveText(
        `1 citation was dropped. The answer cited ${label}, but that citation is not true on the date asked about. ` +
        "The sentence that relied on it was removed. 1 more sentence cited nothing the index could check and was removed.",
      );
      await expect(note.locator("s")).toHaveText(label);
      // and the steps end with the check, "5 of 7 kept"
      await a.locator(".ask-steps-row").click();
      const check = a.locator(".ask-steps-list li").last();
      await expect(check.locator(".ask-step-text")).toHaveText("Checked citations against the index");
      await expect(check.locator(".ask-step-meta")).toHaveText("5 of 7 kept");
      await expect(a.locator(".ask-unsupported, .ask-flag")).toHaveCount(0);
      expect(await violations(page, async (p) => { await go("/ask", p); })).toEqual([]);
    });

    test("Inspect retrieval lists the tool calls and the evidence the run returned", async ({ page, go }) => {
      await go("/ask");
      await ask(page, QUESTION);
      await expect(answers(page).first()).toHaveAttribute("data-status", "done");
      await page.getByRole("button", { name: "Inspect retrieval" }).click();
      const dialog = page.getByRole("dialog");
      await expect(dialog.getByRole("heading", { level: 2, name: "Tool calls" })).toBeVisible();
      await expect(dialog.getByRole("cell", { name: "impact", exact: true }).first()).toBeVisible();
      await expect(dialog.getByRole("cell", { name: "Cited" }).first()).toBeVisible();
      expect(await violations(page, async (p) => { await go("/ask", p); })).toEqual([]);
    });

    test('"/" lists the server\'s commands and "@" searches the server, 8 rows at most', async ({ page, go }) => {
      const reads: string[] = [];
      page.on("request", (r) => { if (/\/(search|ask\/commands)\b/.test(r.url()) || r.url().includes("nodes/workspace/children")) reads.push(new URL(r.url()).pathname.split("/w/")[1] + new URL(r.url()).search); });
      await go("/ask");
      await input(page).fill("/");
      const tools = page.getByRole("listbox", { name: "Tools" });
      await expect(tools.getByRole("option")).toHaveCount(4);
      for (const c of ["/impact", "/path", "/describe", "/changes"]) await expect(tools.getByRole("option", { name: new RegExp(`^${c}`) })).toBeVisible();
      expect(reads.some((r) => r.startsWith("northwind/ask/commands"))).toBe(true);
      expect(await violations(page, async () => {})).toEqual([]);

      // An empty "@" lists services; typing searches.
      await input(page).fill("");
      await input(page).fill("@");
      const files = page.getByRole("listbox", { name: "Files, modules and services" });
      await expect(files.getByRole("option").first()).toBeVisible();
      expect(await files.getByRole("option").count()).toBeLessThanOrEqual(8);
      await input(page).fill("@sche");
      await expect(files.getByRole("option", { name: /^schema\.ts/ })).toBeVisible();
      expect(reads.some((r) => /^northwind\/search\?.*limit=8/.test(r) && /q=sche/.test(r))).toBe(true);
      expect(await files.getByRole("option").count()).toBeLessThanOrEqual(8);
      expect(await violations(page, async () => {})).toEqual([]);

      // Picking one inserts the name and sends its id, not its name.
      const body = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith("/ask/runs"));
      await input(page).fill("/impact @sche");
      await page.keyboard.press("Enter"); // picks schema.ts
      await expect(input(page)).toHaveValue("/impact @schema.ts ");
      await send(page).click();
      const sent = (await body).postDataJSON();
      expect(sent.question).toBe("/impact @schema.ts");
      expect(sent.mentions).toHaveLength(1);
      expect(Object.keys(sent).sort()).toEqual(["mentions", "question"]);
      await expect(answers(page).first()).toHaveAttribute("data-status", "done");
    });

    test("a dropped connection reattaches after the events already read", async ({ page, go }) => {
      const gets: string[] = [];
      await page.route("**/ask/runs", async (route) => {
        // The connection drops after the third event: the response ends early, the run does not.
        const full = await route.fetch();
        const events = (await full.text()).split("\n\n").filter((e) => e.startsWith("id:"));
        await route.fulfill({ response: full, body: events.slice(0, 3).join("\n\n") + "\n\n" });
      });
      await page.route("**/ask/runs/*/events*", async (route) => { gets.push(new URL(route.request().url()).search); await route.continue(); });
      await go("/ask");
      await ask(page, QUESTION);
      await expect(answers(page).first()).toHaveAttribute("data-status", "done", { timeout: 15_000 });
      expect(gets).toEqual(["?after=3"]);
      await expect(answers(page)).toHaveCount(1);
      await expect(answers(page).first().locator(".ask-text").first()).not.toBeEmpty();
    });

    test("a reload reattaches to the run that was still going", async ({ page, go }) => {
      let offline = true;
      const gets: string[] = [];
      await page.context().route("**/ask/runs", async (route) => {
        const full = await route.fetch();
        const events = (await full.text()).split("\n\n").filter((e) => e.startsWith("id:"));
        await route.fulfill({ response: full, body: events.slice(0, 3).join("\n\n") + "\n\n" });
      });
      await page.context().route("**/ask/runs/*/events*", async (route) => {
        gets.push(new URL(route.request().url()).search);
        if (offline) await route.abort("connectionrefused"); else await route.continue();
      });
      await go("/ask");
      await ask(page, QUESTION);
      await expect.poll(() => gets.length, { timeout: 10_000 }).toBeGreaterThan(0);
      await expect(answers(page).first()).toHaveAttribute("data-status", "running");
      await page.waitForTimeout(600); // the thread is saved a moment after it changes
      offline = false;
      await go("/ask");
      await expect(answers(page).first()).toHaveAttribute("data-status", "done", { timeout: 15_000 });
      expect(gets.at(-1)).toBe("?after=3");
      await expect(answers(page)).toHaveCount(1);
    });

    test("Stop sends DELETE for the run and keeps what had arrived", async ({ page, go }) => {
      const deletes: string[] = [];
      await page.route("**/ask/runs", async (route) => {
        const full = await route.fetch();
        const events = (await full.text()).split("\n\n").filter((e) => e.startsWith("id:"));
        await route.fulfill({ response: full, body: events.slice(0, 2).join("\n\n") + "\n\n" });
      });
      // The reattach hangs, as a slow link would, so the answer is still running when Stop is pressed.
      await page.route("**/ask/runs/*/events*", () => {});
      await page.route("**/ask/runs/*", async (route) => {
        if (route.request().method() !== "DELETE") return route.fallback();
        deletes.push(new URL(route.request().url()).pathname);
        await route.continue();
      });
      await go("/ask");
      await ask(page, QUESTION);
      const stop = page.getByRole("button", { name: "Stop the answer" });
      await expect(stop).toBeVisible();
      await stop.click();
      await expect.poll(() => deletes.length).toBe(1);
      expect(deletes[0]).toMatch(/\/api\/v1\/w\/northwind\/ask\/runs\/r[\w-]+$/);
      await expect(answers(page).first()).toHaveAttribute("data-status", "stopped");
      await expect(page.getByText("Stopped. This is what had arrived.")).toBeVisible();
      await expect(send(page)).toBeVisible();
      expect(await violations(page, async (p) => { await go("/ask", p); })).toEqual([]);
    });

    test("the floating panel asks from any route", async ({ page, context, go }) => {
      await context.addInitScript(() => localStorage.setItem("cartograph:ask", JSON.stringify({ mode: "floating", float: "open", threads: [] })));
      await go("/entrypoints");
      const panel = page.getByRole("dialog", { name: "Cartograph AI" });
      await expect(panel).toBeVisible();
      await panel.locator("#ask-input").fill("What does auth-service do?");
      await send(panel).click();
      await expect(panel.locator("article.answer").first()).toHaveAttribute("data-status", "done");
      await expect(panel.locator("article.answer .ask-text").first()).not.toBeEmpty();
      expect(await violations(page, async (p) => { await go("/entrypoints", p); })).toEqual([]);
    });
  });
}
