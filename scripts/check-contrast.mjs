// FE-18: contrast over the token table in app/globals.css. Builds the effective tokens for dark, light and each with
// "More contrast", then checks the text pairs (4.5:1) and the non-text pairs (3:1) that WCAG 2.2 AA asks for.
// Run by `pnpm -s check`. A new token used as text or as a control edge should get a row here.
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("../app/globals.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

/** Declarations of the top-level rule whose selector is exactly `sel` (rules inside @media are skipped). */
function block(sel) {
  const out = {};
  for (const m of css.matchAll(/([^{}@]+?)\s*\{([^{}]*)\}/g)) {
    if (m[1].trim() !== sel) continue;
    for (const d of m[2].matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/g)) out[d[1]] = d[2].trim();
  }
  return out;
}
const dark = block(":root");
const light = { ...dark, ...block(':root[data-theme="light"]') };
const themes = {
  dark,
  light,
  "dark+more": { ...dark, ...block(':root[data-contrast="more"]') },
  "light+more": { ...light, ...block(':root[data-contrast="more"]'), ...block(':root[data-theme="light"][data-contrast="more"]') },
};

function rgba(v, env, depth = 0) {
  v = v.trim();
  let m = v.match(/^var\((--[a-z0-9-]+)\)$/);
  if (m && depth < 8) return rgba(env[m[1]], env, depth + 1);
  m = v.match(/^#([0-9a-f]{6})$/i);
  if (m) return [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16)).concat(1);
  m = v.match(/^rgba?\(\s*([\d.]+)[ ,]+([\d.]+)[ ,]+([\d.]+)(?:\s*[,/]\s*([\d.]+))?\s*\)$/);
  if (m) return [+m[1], +m[2], +m[3], m[4] === undefined ? 1 : +m[4]];
  throw new Error(`cannot read colour ${v}`);
}
const over = (f, b) => [0, 1, 2].map((i) => f[i] * f[3] + b[i] * (1 - f[3])).concat(1);
const lum = ([r, g, b]) => {
  const c = [r, g, b].map((x) => { x /= 255; return x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
};
const ratio = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

const SURFACES = ["bg", "canvas", "panel", "slab", "slab-hi"];
// [foreground, backgrounds, minimum]. A background ending in "+" is a translucent tint laid over --panel.
const ROWS = [
  ...[["text"], ["body"], ["muted"], ["faint"], ["accent"], ["up"], ["down"], ["warn"], ["ph"]].map(([f]) => [f, SURFACES, 4.5]),
  ["on-accent", ["accent"], 4.5], ["on-warn", ["warn"], 4.5], ["on-node", ["node-mix"], 4.5],
  ["accent", ["accent-soft+"], 4.5], ["down", ["down-bg+"], 4.5], ["up", ["up-bg+"], 4.5], ["down-text", ["down-bg+"], 4.5],
  ["warn-text", ["warn-bg"], 4.5], ["warn-body", ["warn-bg"], 4.5], ["warn-muted", ["warn-bg"], 4.5], ["demo-text", ["demo-bg"], 4.5],
  ["text", ["seg", "seg-on"], 4.5], ["muted", ["seg"], 4.5],
  // non-text (1.4.11): focus ring and outlines, control edges, chart marks, link strokes
  ["accent", SURFACES, 3], ["control", ["bg", "canvas", "panel"], 3], ["chart", ["canvas", "panel"], 3],
  ["chart-line", ["canvas", "panel"], 3], ["edge", ["canvas"], 3],
];

const fails = [];
let n = 0;
for (const [name, env] of Object.entries(themes)) {
  for (const [fg, bgs, min] of ROWS) {
    for (const bg of bgs) {
      if (!env[`--${fg}`]) throw new Error(`${name}: no token --${fg}`);
      const tint = bg.endsWith("+");
      const key = tint ? bg.slice(0, -1) : bg;
      if (!env[`--${key}`]) throw new Error(`${name}: no token --${key}`);
      const b = tint ? over(rgba(env[`--${key}`], env), rgba(env["--panel"], env)) : rgba(env[`--${key}`], env);
      n++;
      const r = ratio(over(rgba(env[`--${fg}`], env), b), b);
      if (r < min) fails.push(`${name}: --${fg} on --${key}  ${r.toFixed(2)} < ${min}`);
    }
  }
}
if (fails.length) { console.error(fails.join("\n")); process.exit(1); }
console.log(`contrast ok: ${n} pairs over ${Object.keys(themes).join(", ")}`);
