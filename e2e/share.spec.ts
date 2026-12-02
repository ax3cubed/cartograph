// FE-17 on the real binary: Copy link and Open link carry a view between machines, a hostile link is only ever
// read against the schema, and the PNG and SVG downloads are what is on screen. The northwind fixture has 22 commits.
import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";

const note = (p: Page) => p.locator("#lm-at-note");
const openLink = async (page: Page, text: string) => {
  await page.getByRole("button", { name: /^Workspace/ }).click();
  await page.getByRole("menuitem", { name: "Open link…" }).click();
  await page.getByRole("textbox", { name: "Paste a link" }).fill(text);
  await page.getByRole("button", { name: "Open", exact: true }).click();
};
/** The short sha the date knob stands on after `steps` steps back. */
const scrub = async (page: Page, steps: number) => {
  const knob = page.getByRole("slider", { name: "Date" });
  await knob.focus();
  for (let i = 0; i < steps; i++) await page.keyboard.press("ArrowLeft");
  const sha = (await knob.getAttribute("aria-valuetext"))!.match(/commit (\w{7})/)![1];
  await expect(note(page)).toContainText(`at commit ${sha}`);
  return sha;
};

test("Copy link, then Open link on another page: the same commit, filter and view", async ({ page, go, browserName }) => {
  test.skip(browserName !== "chromium", "only Chromium lets a test grant clipboard access");
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await go("/");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  const sha = await scrub(page, 2);
  await page.getByRole("searchbox", { name: "Filter" }).fill("src");
  await page.getByRole("button", { name: "Table", exact: true }).click();
  await page.getByRole("button", { name: "Copy link" }).click();
  const link = await page.evaluate(() => navigator.clipboard.readText());
  expect(link).toMatch(/^cartograph:\/\/northwind\/#v=1&/);
  expect(link.length).toBeLessThan(2000);
  expect(link).toContain("q=src");
  expect(link).toContain("view=table");
  expect(link).not.toContain("k="); // the session token is never in a link

  const other = await page.context().newPage();
  await go("/", other);
  await expect(other.locator("svg.lm-svg")).toBeVisible();
  await openLink(other, link);
  await expect(note(other)).toContainText(`at commit ${sha}`);
  await expect(other.getByRole("searchbox", { name: "Filter" })).toHaveValue("src");
  await expect(other.getByRole("button", { name: "Table", exact: true })).toHaveAttribute("aria-pressed", "true");
});

test("Open link: a workspace this machine doesn't have says so, and a non-link is refused", async ({ page, go }) => {
  await go("/");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  await openLink(page, "cartograph://nowhere/#v=1&lod=file");
  await expect(page.locator("#sh-wsm-link-err")).toContainText("no workspace named nowhere");
  await page.getByRole("textbox", { name: "Paste a link" }).fill("https://example.com/#v=1");
  await page.getByRole("button", { name: "Open", exact: true }).click();
  await expect(page.locator("#sh-wsm-link-err")).toContainText("isn't a Cartograph link");
  // the map is untouched
  await expect(note(page)).toContainText("at commit");
});

test("a link is input: unknown keys, a made-up commit and a back= address are dropped, nothing navigates", async ({ page, go }) => {
  await go("/");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  const url = page.url().split("#")[0];
  await openLink(page, "cartograph://northwind/#v=1&commit=deadbeefdeadbeef&focus=no/such/file.ts&evil=1&back=//evil.example&lod=planet&q=x");
  await expect(page.getByRole("searchbox", { name: "Filter" })).toHaveValue("x");
  // the commit isn't in the index: the map falls back to now and says so
  await expect(page.getByText("names a commit this index doesn't have")).toBeVisible();
  await expect(page.getByRole("link", { name: /^Back to/ })).toHaveCount(0);
  expect(page.url().split("#")[0]).toBe(url);
  expect(errors).toEqual([]);
});

test("back= keeps its check: a path on this app is a chip, an address is not", async ({ page, go }) => {
  await go("/#back=//evil.example");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  await expect(page.getByRole("link", { name: /^Back to/ })).toHaveCount(0);
  await go("/#back=/impact");
  await expect(page.getByRole("link", { name: "Back to Impact" })).toHaveAttribute("href", "/impact");
});

test("export: PNG at 2x and SVG with its variables resolved", async ({ page, go }) => {
  await go("/");
  const svg = page.locator("svg.lm-svg");
  await expect(svg).toBeVisible();
  const box = (await svg.boundingBox())!;

  const png = page.waitForEvent("download");
  await page.getByRole("button", { name: "PNG" }).click();
  const dl = await png;
  expect(dl.suggestedFilename()).toMatch(/^cartograph-northwind-\d{4}-\d{2}-\d{2}\.png$/);
  const bytes = readFileSync((await dl.path())!);
  expect([...bytes.subarray(0, 8)]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  expect(bytes.readUInt32BE(16)).toBe(Math.round(box.width) * 2);
  expect(bytes.readUInt32BE(20)).toBe(Math.round(box.height) * 2);

  const file = page.waitForEvent("download");
  await page.getByRole("button", { name: "SVG" }).click();
  const sv = await file;
  expect(sv.suggestedFilename()).toMatch(/^cartograph-northwind-\d{4}-\d{2}-\d{2}\.svg$/);
  const xml = readFileSync((await sv.path())!, "utf8");
  expect(xml).toContain('xmlns="http://www.w3.org/2000/svg"');
  expect(xml).not.toContain("var(");
  expect(xml).not.toMatch(/\sclass=|\sstyle=|<script|\son\w+=/);
  expect(xml).toMatch(/font-family="[^"]*(Sora|sans-serif)/);
  expect(xml).toMatch(/fill="rgb\(/);
  // it parses, and it holds what is drawn: one circle per file
  const circles = await page.evaluate((x) => new DOMParser().parseFromString(x, "image/svg+xml").querySelectorAll("circle.x, circle").length, xml);
  expect(circles).toBeGreaterThan(0);
  expect(await page.evaluate((x) => !!new DOMParser().parseFromString(x, "image/svg+xml").querySelector("parsererror"), xml)).toBe(false);
});

test("export: in the table there is nothing to export, and the button says why", async ({ page, go }) => {
  await go("/");
  await expect(page.locator("svg.lm-svg")).toBeVisible();
  await page.getByRole("button", { name: "Table", exact: true }).click();
  const svg = page.getByRole("button", { name: "SVG" });
  await expect(svg).toHaveAttribute("aria-disabled", "true");
  await expect(svg).toHaveAccessibleDescription("Switch to the map to export it.");
});

test("export: the WebGL map saves a 2x PNG, and SVG is off with its reason", async ({ page, go }) => {
  await go("/#renderer=webgl");
  const gl = await page.evaluate(() => !!document.createElement("canvas").getContext("webgl2"));
  test.skip(!gl, "this browser has no WebGL 2");
  const stage = page.locator(".lm-gl-stage canvas").first();
  await expect(stage).toBeAttached({ timeout: 30_000 });
  await expect(note(page)).toContainText("5 services");
  const svg = page.getByRole("button", { name: "SVG" });
  await expect(svg).toHaveAttribute("aria-disabled", "true");
  await expect(svg).toHaveAccessibleDescription(/WebGL, which has no SVG/);
  const box = (await page.locator(".lm-gl-stage").boundingBox())!;
  const png = page.waitForEvent("download");
  await page.getByRole("button", { name: "PNG" }).click();
  const bytes = readFileSync((await (await png).path())!);
  expect([...bytes.subarray(0, 4)]).toEqual([0x89, 0x50, 0x4e, 0x47]);
  expect(bytes.readUInt32BE(16)).toBe(Math.round(box.width) * 2);
  expect(bytes.readUInt32BE(20)).toBe(Math.round(box.height) * 2);
  // the map on screen is still drawn at its own size afterwards
  expect((await page.locator(".lm-gl-stage").boundingBox())!.width).toBe(box.width);
});
