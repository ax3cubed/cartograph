// HD-15: the docs pages in site/ at phone width (390 px). They are static files, so this opens them from disk with no
// server. No horizontal scroll, the section headings are there, and nothing is requested from another host. The long
// command blocks scroll inside their own box instead of widening the page.
import { expect, test } from "@playwright/test";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const PAGES = [
  { file: "get-started.html", heading: "Get started", sections: ["needs", "install", "map", "current", "correct", "editor", "trouble"] },
  { file: "cli.html", heading: "Command reference", sections: ["cartograph", "cartograph-sync", "cartograph-mcp-token"] },
  { file: "config.html", heading: "Configuration reference", sections: ["manifest", "overrides", "config", "providers"] },
  { file: "mcp.html", heading: "MCP tool reference", sections: ["tool-status", "tool-impact", "tool-correct", "instructions"] },
  { file: "adapters.html", heading: "Adapter reference", sections: ["guide", "adapter-toml", "fact-line"] },
];

test.use({ viewport: { width: 390, height: 844 } });

for (const p of PAGES) {
  test(`site/${p.file} fits 390 px`, async ({ page }) => {
    const requests: string[] = [];
    page.on("request", (r) => requests.push(r.url()));
    await page.goto(pathToFileURL(join(process.cwd(), "site", p.file)).href);
    await expect(page.getByRole("heading", { level: 1, name: p.heading })).toBeVisible();
    for (const id of p.sections) await expect(page.locator(`#${id}`)).toHaveCount(1);
    const over = await page.evaluate(() => Math.max(document.documentElement.scrollWidth, document.body.scrollWidth) - window.innerWidth);
    expect(over, "the page reaches past the right edge").toBeLessThanOrEqual(0);
    expect(requests.filter((u) => !u.startsWith("file:") && !u.startsWith("data:")), "requests off disk").toEqual([]);
  });
}
