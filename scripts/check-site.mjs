// HD-15: the static site's links, offline. Every local href and src in site/*.html must point at a file that
// exists, and every #fragment at an id on the page it names. External links are not fetched. The two docs pages
// must also load nothing from another host: no script, stylesheet, font, image or frame, and no inline @import.
import { readdirSync, readFileSync, existsSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const site = resolve(import.meta.dirname, "..", "site");
/** Pages that promise to load nothing from another host (HD-15). */
const STRICT = new Set(["get-started.html", "cli.html", "config.html", "mcp.html", "adapters.html"]);

const pages = readdirSync(site).filter((f) => f.endsWith(".html"));
const read = (f) => readFileSync(join(site, f), "utf8");
const ids = new Map(pages.map((f) => [f, new Set([...read(f).matchAll(/\sid=["']([^"']+)["']/g)].map((m) => m[1]))]));

const problems = [];
for (const page of pages) {
  const html = read(page);
  for (const [, attr, raw] of html.matchAll(/\s(href|src)=["']([^"']*)["']/g)) {
    const url = raw.replace(/&amp;/g, "&");
    if (/^(mailto:|tel:|data:|javascript:)/i.test(url)) continue;
    if (/^(https?:)?\/\//i.test(url)) {
      // A link to another site is fine; loading from one is not.
      const loads = attr === "src" || new RegExp(`<link\\b[^>]*\\shref=["']${raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}["']`).test(html);
      if (STRICT.has(page) && loads) problems.push(`${page}: loads ${url} from another host`);
      continue;
    }
    const [path, frag] = url.split("#");
    const file = path === "" ? page : join(dirname(page), path);
    const abs = join(site, file);
    if (path !== "" && !(existsSync(abs) && statSync(abs).isFile())) {
      problems.push(`${page}: ${attr}="${url}" points at a file that doesn't exist`);
      continue;
    }
    if (frag !== undefined && frag !== "" && file.endsWith(".html") && !ids.get(file)?.has(decodeURIComponent(frag))) {
      problems.push(`${page}: ${attr}="${url}" points at an id that isn't on ${file}`);
    }
  }
  if (STRICT.has(page) && /<script\b|@import|<iframe\b|<link[^>]+rel=["']?(preconnect|dns-prefetch|preload)/i.test(html)) {
    problems.push(`${page}: has a script, @import, iframe or preconnect`);
  }
}
for (const page of STRICT) if (!pages.includes(page)) problems.push(`${page}: missing`);

if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}
console.log(`site: ${pages.length} pages, links and anchors resolve`);
