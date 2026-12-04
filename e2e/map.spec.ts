// The restored map (board 03, FE-06): modes and the morph, level of detail, the focus view, the left rail, the right
// panel, hover cards, links that open the inspector, the node menu, "+N" aggregates, filters, and the opening and
// failed states. Each runs in Chromium, Firefox and WebKit against the real binary.
import { expect, test } from "./fixtures";

const svg = (p: import("@playwright/test").Page) => p.locator("svg.lm-svg");
const node = (p: import("@playwright/test").Page, kind: string) => svg(p).locator(`g.node.k-${kind}`);

test("a small workspace opens on its services and their modules", async ({ page, go }) => {
  await go("/");
  await expect(node(page, "service").first()).toBeVisible();
  expect(await node(page, "service").count()).toBeGreaterThan(1);
  expect(await node(page, "module").count()).toBeGreaterThan(1);
  await expect(page.getByRole("group", { name: /Network map, modules visible/ })).toBeVisible();
});

test("modes: Network, Adaptive and Ontology keep the same nodes in other places", async ({ page, go }) => {
  await go("/#lod=service");
  const modes = page.getByRole("tablist", { name: "Map mode" });
  const places = () => svg(page).locator("g.node.k-service").evaluateAll((ns) => Object.fromEntries(ns.map((n) => [n.getAttribute("data-id")!, (n as SVGElement).style.transform])));
  await expect(node(page, "service").first()).toBeVisible();
  const network = await places();
  await modes.getByRole("tab", { name: "Ontology" }).click();
  await expect(svg(page)).toHaveAttribute("data-mode", "ontology");
  await expect.poll(async () => JSON.stringify(await places())).not.toBe(JSON.stringify(network));
  const ontology = await places();
  expect(Object.keys(ontology).sort()).toEqual(Object.keys(network).sort());
  await modes.getByRole("tab", { name: "Adaptive" }).click();
  await expect(svg(page)).toHaveAttribute("data-mode", "adaptive");
  await modes.getByRole("tab", { name: "Network" }).click();
  await expect(svg(page)).toHaveAttribute("data-mode", "network");
  await expect.poll(async () => JSON.stringify(await places())).toBe(JSON.stringify(network));
  // the tabs take the arrow keys
  await modes.getByRole("tab", { name: "Network" }).focus();
  await page.keyboard.press("ArrowRight");
  await expect(modes.getByRole("tab", { name: "Adaptive" })).toHaveAttribute("aria-selected", "true");
});

test("level of detail: the Detail menu sets services, modules or files", async ({ page, go }) => {
  await go("/");
  const detail = page.getByRole("combobox", { name: "Level of detail" });
  await detail.selectOption("service");
  await expect(node(page, "module")).toHaveCount(0);
  expect(await node(page, "service").count()).toBeGreaterThan(1);
  await detail.selectOption("file");
  await expect(node(page, "file").first()).toBeVisible();
  await detail.selectOption("auto");
  await expect(page.getByRole("group", { name: /Network map, modules visible/ })).toBeVisible();
});

test("a +N aggregate on a module opens its files in place", async ({ page, go }) => {
  await go("/");
  const before = await node(page, "file").count();
  const agg = svg(page).getByRole("button", { name: /^\+\d+ files in / }).first();
  await expect(agg).toBeVisible();
  await agg.locator("text.map-agg-n").click();
  await expect.poll(() => node(page, "file").count()).toBeGreaterThan(before);
  // open, the ring is the button (its dashes are the hit area); the keyboard reaches it too
  const hide = svg(page).getByRole("button", { name: /^Hide \d+ files in / }).first();
  await hide.focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => node(page, "file").count()).toBe(before);
});

test("focus view: Enter on a service shows its links, Escape and Back return", async ({ page, go }) => {
  await go("/#lod=service");
  const target = node(page, "service").filter({ hasText: "billing" }).first();
  await expect(target).toBeVisible();
  await target.dblclick();
  await expect(page.getByRole("group", { name: /Links of / })).toBeVisible();
  await expect(svg(page).getByText("Depends on", { exact: true })).toBeVisible();
  await expect(svg(page).getByText("Used by", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: /^Back to the map/ }).click();
  await expect(page.getByRole("group", { name: /Network map/ })).toBeVisible();
  // #focus= opens the focus view too
  const id = await target.getAttribute("data-id");
  await go(`/#focus=${id}`);
  await expect(page.getByRole("group", { name: /Links of / })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("group", { name: /Network map/ })).toBeVisible();
});

test("the rail lists services with their links, scopes the map, and folds with [", async ({ page, go }) => {
  await go("/");
  const rail = page.getByRole("navigation", { name: "Workspace tree" });
  const tree = rail.getByRole("tree", { name: "Services" });
  await expect(tree.getByRole("treeitem").first()).toBeVisible();
  const rows = await tree.getByRole("treeitem").count();
  expect(rows).toBeGreaterThan(2);
  // a figure and a change on every row
  await expect(tree.getByRole("treeitem").first().locator(".num")).toHaveText(/^\d+$/);
  await expect(tree.getByRole("treeitem").first().locator(".delta")).toBeVisible();
  // a row selects: the rest of the map dims, and the panel shows the node
  await tree.getByRole("treeitem", { name: /billing/ }).first().click();
  await expect(svg(page).locator("g.node.is-dim").first()).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Selected service" })).toBeVisible();
  // the filter narrows the tree
  await rail.getByRole("textbox", { name: /^Filter \d+ services/ }).fill("billing");
  await expect.poll(() => tree.getByRole("treeitem").count()).toBeLessThan(rows);
  // [ folds the rail to its strip and back
  await page.locator("#lm-at-note").click();
  await page.keyboard.press("[");
  await expect(rail).toHaveClass(/is-collapsed/);
  await page.keyboard.press("[");
  await expect(rail).toHaveClass(/is-open/);
});

test("the right panel with nothing selected: the workspace's figures and its busiest services", async ({ page, go }) => {
  await go("/");
  const wp = page.getByRole("region", { name: /^Details for / });
  await expect(wp).toBeVisible();
  await expect(wp).toContainText("Links");
  await expect(wp).toContainText("Cross-service");
  await expect(wp).toContainText("Churn 90d");
  await expect(wp.getByRole("heading", { name: "Busiest services" })).toBeVisible();
  expect(await wp.locator(".lm-wp-rank li").count()).toBeGreaterThan(0);
  // a busiest service opens its details
  await wp.locator(".lm-wp-rank button").first().click();
  await expect(page.getByRole("complementary", { name: "Selected service" })).toBeVisible();
});

test("hover cards say what a node and a line are", async ({ page, go }) => {
  await go("/#lod=service");
  const n = node(page, "service").filter({ hasText: "billing" }).first();
  await expect(n).toBeVisible();
  await n.hover();
  const card = page.getByRole("tooltip");
  await expect(card).toBeVisible();
  await expect(card).toContainText("billing");
  await page.mouse.move(2, 400);
  await expect(card).toHaveCount(0);
  // a line
  const dot = svg(page).locator(".link-hit-dot").first();
  await dot.hover({ force: true });
  await expect(page.getByRole("tooltip")).toBeVisible();
});

test("a line opens its links, and a link opens the inspector", async ({ page, go }) => {
  await go("/#lod=file");
  await expect(node(page, "file").first()).toBeVisible();
  await svg(page).getByRole("button", { name: /^Inspect charge\.ts → stripeAdapter\.ts/ }).dispatchEvent("click");
  const link = page.getByRole("region", { name: "Link details" });
  await expect(link).toBeVisible();
  await expect(link).toContainText("Parsed from the source");
  await link.getByRole("button", { name: "Back" }).click();
  await expect(page.getByRole("region", { name: /^Details for / })).toBeVisible();
  // a line holding several links lists them, each with a Why
  await go("/#lod=service");
  await svg(page).locator(".link-hit-g").first().dispatchEvent("click");
  const list = page.getByRole("region", { name: "Links in this line" });
  if (await list.count()) {
    await list.getByRole("button", { name: /^Why:/ }).first().click();
    await expect(page.getByRole("region", { name: "Link details" })).toBeVisible();
  } else await expect(page.getByRole("region", { name: "Link details" })).toBeVisible();
});

test("the node menu: right-click a node to pin it, open its focus view or ask about it", async ({ page, go }) => {
  await go("/#lod=service");
  const n = node(page, "service").filter({ hasText: "billing" }).first();
  await expect(n).toBeVisible();
  await n.click({ button: "right" });
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  for (const item of ["Pin", "Open focus view", "Show details", "Ask about this", "What breaks if this changes", "Trace on the map", "Copy path"]) {
    await expect(menu.getByRole("menuitem", { name: new RegExp(`^${item}`) })).toBeVisible();
  }
  await menu.getByRole("menuitem", { name: /^Pin/ }).click();
  await expect(page.locator(".pins summary")).toContainText("1");
  await expect(n).toHaveAccessibleName(/pinned/);
  // the key pins and unpins the selected node
  await n.click();
  await page.keyboard.press("p");
  await expect(page.locator(".pins summary")).toContainText("0");
  // Open focus view from the menu
  await n.click({ button: "right" });
  await page.getByRole("menuitem", { name: /^Open focus view/ }).click();
  await expect(page.getByRole("group", { name: /Links of / })).toBeVisible();
});

test("the same menu is on the rail and on a line", async ({ page, go }) => {
  await go("/");
  const tree = page.getByRole("tree", { name: "Services" });
  await tree.getByRole("treeitem").first().click({ button: "right" });
  await expect(page.getByRole("menu").getByRole("menuitem", { name: /^Show details/ })).toBeVisible();
  await page.keyboard.press("Escape");
  await go("/#lod=file");
  await svg(page).locator(".link-hit-g").first().dispatchEvent("contextmenu", { clientX: 300, clientY: 300 });
  await expect(page.getByRole("menu").getByRole("menuitem", { name: /^Inspect link/ })).toBeVisible();
});

test("link types and 'used by at least' narrow the map; an empty result offers the fix", async ({ page, go }) => {
  await go("/#lod=service");
  await expect(node(page, "service").first()).toBeVisible();
  await page.getByText("Filters", { exact: false }).first().click();
  // the fixture has no database links, so this leaves nothing to draw
  await page.getByRole("combobox", { name: "Link type" }).selectOption("db");
  await expect(page.locator(".lm-nomatch")).toBeVisible();
  await expect(page.locator(".lm-nomatch")).toContainText("Nothing matches these filters");
  await page.getByRole("button", { name: "Apply fixes" }).click();
  await expect(page.locator(".lm-nomatch")).toHaveCount(0);
  await expect(node(page, "service").first()).toBeVisible();
  await page.getByRole("combobox", { name: "Link type" }).selectOption("event");
  await page.getByRole("combobox", { name: "Used by at least" }).selectOption("1");
  await expect(page.locator("summary", { hasText: "Filters" })).toContainText("2");
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(page.locator("summary", { hasText: "Filters" }).locator("b")).toHaveCount(0);
});

test("the legend lists link styles and the domain colours, one source", async ({ page, go }) => {
  await go("/");
  await page.locator("details.map-legend > summary").click();
  const legend = page.locator("details.map-legend");
  for (const w of ["Exact", "Likely", "Guessed", "Overridden", "Cross-service", "Bundle of links"]) await expect(legend).toContainText(w);
  expect(await legend.locator(".map-doms span").count()).toBeGreaterThan(0);
  await expect(legend.getByRole("checkbox", { name: /^Show weak links/ })).toBeVisible();
});

test("opening: the map waits on a card that names its steps, then draws", async ({ page, go }) => {
  await page.route("**/api/v1/w/*/graph*", async (r) => { await new Promise((x) => setTimeout(x, 1500)); await r.continue(); });
  await go("/");
  const card = page.getByRole("status").filter({ hasText: /^Opening / });
  await expect(card).toBeVisible();
  await expect(card).toContainText("Read index header");
  await expect(card).toContainText("Load services");
  await expect(node(page, "service").first()).toBeVisible({ timeout: 20_000 });
  await expect(card).toHaveCount(0);
});

test("failed: an index that needs a rebuild says what to run, and Try again retries", async ({ page, go }) => {
  let fail = true;
  await page.route("**/api/v1/w/*/graph*", async (r) => {
    if (!fail) return r.continue();
    await r.fulfill({ status: 503, contentType: "application/json", body: JSON.stringify({ error: { code: "index_damaged", what: "the index can't be opened", why: "the file is damaged", try: "rebuild it with the command below" } }) });
  });
  await go("/");
  const alert = page.getByRole("alert").filter({ hasText: "can't be read" });
  await expect(alert).toBeVisible();
  await expect(alert).toContainText("File damaged");
  await expect(alert).toContainText("cartograph index --rebuild");
  await expect(alert.getByRole("button", { name: "Copy command" })).toBeVisible();
  await expect(alert.getByRole("link", { name: "Open another index" })).toHaveAttribute("href", /\/welcome/);
  fail = false;
  await alert.getByRole("button", { name: "Try again" }).click();
  await expect(node(page, "service").first()).toBeVisible();
  await expect(alert).toHaveCount(0);
});

test("failed: an index written by a newer Cartograph is told apart from a damaged one", async ({ page, go }) => {
  await page.route("**/api/v1/w/*/graph*", (r) => r.fulfill({ status: 503, contentType: "application/json", body: JSON.stringify({ error: { code: "index_too_new", what: "the index schema is newer than this app", why: "it was written by Cartograph 9", try: "update the app" } }) }));
  await go("/");
  const alert = page.locator(".lm-open[role=alert]");
  await expect(alert).toContainText("Schema newer than this app");
  await expect(alert.locator(".io-code")).toHaveCount(0);
});

test("the WebGL map has all three layouts, and the canvas changes between them", async ({ page, go }) => {
  await go("/#renderer=webgl");
  const gl = await page.evaluate(() => !!document.createElement("canvas").getContext("webgl2"));
  test.skip(!gl, "this browser has no WebGL 2");
  const stage = page.locator(".lm-gl-stage");
  await expect(page.locator(".lm-gl-stage canvas").first()).toBeAttached({ timeout: 30_000 });
  const modes = page.getByRole("tablist", { name: "Map mode" });
  for (const m of ["Network", "Adaptive", "Ontology"]) await expect(modes.getByRole("tab", { name: m })).toBeEnabled();
  const network = (await stage.screenshot()).toString("base64");
  await modes.getByRole("tab", { name: "Ontology" }).click();
  await expect(modes.getByRole("tab", { name: "Ontology" })).toHaveAttribute("aria-selected", "true");
  await expect.poll(async () => (await stage.screenshot()).toString("base64"), { timeout: 15_000 }).not.toBe(network);
  await modes.getByRole("tab", { name: "Adaptive" }).click();
  await expect(modes.getByRole("tab", { name: "Adaptive" })).toHaveAttribute("aria-selected", "true");
  await modes.getByRole("tab", { name: "Network" }).click();
  // back on the network the canvas is what it was
  await expect.poll(async () => (await stage.screenshot()).toString("base64"), { timeout: 15_000 }).toBe(network);
  // the keys switch layouts there too
  await page.locator("body").click({ position: { x: 5, y: 5 } });
  await page.keyboard.press("3");
  await expect(modes.getByRole("tab", { name: "Ontology" })).toHaveAttribute("aria-selected", "true");
});

test("a link opened with mode= lands on that layout, and one without it on Network", async ({ page, go }) => {
  await go("/#v=1&mode=ontology");
  const modes = page.getByRole("tablist", { name: "Map mode" });
  await expect(modes.getByRole("tab", { name: "Ontology" })).toHaveAttribute("aria-selected", "true");
  await go("/#v=1&lod=service");
  await expect(modes.getByRole("tab", { name: "Network" })).toHaveAttribute("aria-selected", "true");
});

test("Group by and the 30-day highlight are on the bar", async ({ page, go }) => {
  await go("/#lod=service");
  await expect(node(page, "service").first()).toBeVisible();
  const group = page.getByRole("combobox", { name: "Group by" });
  await expect(group).toHaveValue("domain");
  await group.selectOption("none");
  await expect(svg(page).locator("path.link.is-bundle")).toHaveCount(0);
  await expect(svg(page).locator("text.map-dom")).toHaveCount(0);
  await group.selectOption("domain");
  const recent = page.getByRole("button", { name: "Last 30 days" });
  await expect(recent).toHaveAttribute("aria-pressed", "true");
  await recent.click();
  await expect(recent).toHaveAttribute("aria-pressed", "false");
  await expect(svg(page).locator("path.link.is-recent")).toHaveCount(0);
});

test("Mark link as wrong opens the correction dialog on a single link", async ({ page, go }) => {
  await go("/#lod=file");
  await expect(node(page, "file").first()).toBeVisible();
  await svg(page).getByRole("button", { name: /^Inspect charge\.ts → stripeAdapter\.ts/ }).dispatchEvent("contextmenu", { clientX: 300, clientY: 300 });
  await page.getByRole("menuitem", { name: /^Mark link as wrong/ }).click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.getByRole("dialog")).toContainText(/link/i);
});
