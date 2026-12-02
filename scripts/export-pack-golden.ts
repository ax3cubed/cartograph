// AI-16: runs the TypeScript packer's `rank` (lib/ai.ts before the Rust agent replaced it) on the demo
// workspace for each golden question and writes the evidence and the ranking the Rust packer must give
// on the northwind fixture, by path (Rust ids are opaque).
//   node --experimental-strip-types scripts/export-pack-golden.ts > crates/cartograph-server/tests/pack_golden.json

import { SUGGESTIONS, ask } from "./ask-engine.ts";
import { LINKS, NODES, dayMs, byId, isActive } from "../lib/workspace.ts";

// The same links the index holds (see export-ask-golden.ts).
const real = (l: (typeof LINKS)[number]) =>
  ["imports", "calls", "event"].includes(l.type) && byId.get(l.from)!.lang === "TS" && byId.get(l.to)!.lang === "TS";
for (let i = LINKS.length - 1; i >= 0; i--) if (!real(LINKS[i])) LINKS.splice(i, 1);

const NOW = dayMs("2026-11-07");

// Verbatim from lib/ai.ts.
function rank(seeds: string[], t: number) {
  const ids = NODES.filter((n) => n.kind !== "workspace").map((n) => n.id);
  const adj = new Map(ids.map((id) => [id, [] as string[]]));
  for (const l of LINKS) if (isActive(l, t)) (adj.get(l.from)?.push(l.to), adj.get(l.to)?.push(l.from));
  const home = new Map(ids.map((id) => [id, seeds.length ? (seeds.includes(id) ? 1 / seeds.length : 0) : 1 / ids.length]));
  let r = new Map(home);
  for (let i = 0; i < 20; i++) {
    const next = new Map(ids.map((id) => [id, 0.15 * home.get(id)!]));
    for (const id of ids) {
      const out = adj.get(id)!;
      for (const o of out) next.set(o, next.get(o)! + (0.85 * r.get(id)!) / out.length);
    }
    r = next;
  }
  return r;
}

const path = (id: string) => byId.get(id)!.path;
const cases = SUGGESTIONS.map((q) => {
  const evidence = [...new Set(ask(q, NOW, {}).nodes.filter((id) => byId.has(id)))];
  const ranked = [...rank(evidence, NOW)]
    .filter(([id, s]) => !evidence.includes(id) && s > 0)
    .sort((a, b) => b[1] - a[1])
    .map(([id, s]) => ({ path: path(id), score: s }));
  return { q, evidence: evidence.map(path), ranked };
});
console.log(JSON.stringify({ now_ms: NOW, cases }, null, 2));
