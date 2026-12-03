// FE-22: DESIGN.md and app/globals.css name the same theme tokens. Every custom property that globals.css declares must
// appear in DESIGN.md in backticks, and every `--token` DESIGN.md names must be declared. Run by `pnpm -s check`.
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../app/globals.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const doc = readFileSync(new URL("../DESIGN.md", import.meta.url), "utf8");

const declared = new Set([...css.matchAll(/(?:^|[;{\s])(--[a-z0-9-]+)\s*:/g)].map((m) => m[1]));
// A token in DESIGN.md is a `--name` inside backticks; `--name: value` forms count as the name.
const named = new Set([...doc.matchAll(/`(--[a-z0-9-]+)[^`]*`/g)].map((m) => m[1]));
// "`--space-1` to `--space-8`" names every step between them.
for (const m of doc.matchAll(/`--([a-z-]+)-(\d+)` to `--\1-(\d+)`/g)) for (let i = +m[2]; i <= +m[3]; i++) named.add(`--${m[1]}-${i}`);
// Properties a page or component sets for itself and that are not theme tokens.
const local = new Set((process.env.DESIGN_LOCAL ?? "").split(",").filter(Boolean));

const undocumented = [...declared].filter((t) => !named.has(t)).sort();
const unknown = [...named].filter((t) => !declared.has(t) && !local.has(t)).sort();

if (undocumented.length || unknown.length) {
  if (undocumented.length) console.error(`In app/globals.css but not in DESIGN.md: ${undocumented.join(", ")}`);
  if (unknown.length) console.error(`In DESIGN.md but not in app/globals.css: ${unknown.join(", ")}`);
  process.exit(1);
}
console.log(`design tokens ok: ${declared.size} in app/globals.css, all named in DESIGN.md`);
