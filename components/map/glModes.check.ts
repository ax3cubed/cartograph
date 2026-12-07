// FE-08: the WebGL map's Adaptive and Ontology layouts and the 30-day highlight. Run with `pnpm check`.
import assert from "node:assert/strict";
import type { GraphSlice } from "../../lib/api/types.gen.ts";
import { layout, rollUp, type Structure } from "./levels.ts";
import { buildModel } from "./graphModel.ts";
import { adaptiveAlt, ontologyAlt, posIn, sizeK } from "./glModes.ts";
import { recentLinks, seqClock, DAY_MS } from "./recent.ts";

const st: Structure = {
  services: ["a", "b", "c"].map((id) => ({ id, kind: "service" as const, name: id, path: id, service: id })),
  modules: ["a/x", "a/y", "b/z", "c/w"].map((id) => ({ id, kind: "module" as const, name: id, path: id, service: id.split("/")[0] })),
};
const names = ["a/x/1.ts", "a/x/2.ts", "a/y/3.ts", "b/z/4.ts", "b/5.ts", "c/w/6.ts", "c/w/7.ts"];
const links = [[0, 3], [1, 3], [3, 5], [2, 5], [5, 6], [4, 0]] as const;
const s = {
  lod: "file", at: undefined,
  nodes: { id: names.map((_, i) => `f${i}`), kind: names.map(() => "file"), name: names, parent: names.map(() => -1), children: names.map(() => 0), size: names.map(() => 1), x: names.map(() => 0), y: names.map(() => 0) },
  links: { id: links.map((_, j) => `l${j}`), from: links.map((l) => l[0]), to: links.map((l) => l[1]), kind: links.map(() => "imports"), level: links.map(() => "exact"), score: links.map(() => 1), corrected: links.map(() => false), weight: links.map(() => 1), added_seq: links.map((_, j) => (j === 5 ? -1 : j * 10)), removed_seq: links.map(() => -1) },
} as unknown as GraphSlice;

const L = layout(s, st);
const m = buildModel(st, s);
const parentOf = (id: string) => st.modules.find((x) => x.id === id)?.service;

// ontology: every service, module and file has a place inside the plane's box, and the camera box is kept
const ont = ontologyAlt(m, L);
const inside = (p: { x: number; y: number }) => p.x >= L.box.x[0] - 1 && p.x <= L.box.x[1] + 1 && p.y >= L.box.y[0] - 1 && p.y <= L.box.y[1] + 1;
for (const id of ["a", "b", "c", "a/x", "c/w"]) assert.ok(inside(ont.abs.get(id)!), `${id} inside the box`);
for (let i = 0; i < names.length; i++) assert.ok(inside(ont.files!.get(`f${i}`)!), `f${i} inside the box`);
assert.ok(ont.k.service > 0 && ont.k.service <= 1 && ont.k.module > 0 && ont.k.module <= 1);
assert.deepEqual(ontologyAlt(m, L).abs, ont.abs, "deterministic");

// adaptive: deterministic, every service and module placed, modules stay near their service, no overlap of services
const svc = rollUp(s, st, "service"), mod = rollUp(s, st, "module");
const ad = adaptiveAlt(L, parentOf, svc, mod);
assert.deepEqual(adaptiveAlt(L, parentOf, svc, mod).abs, ad.abs, "deterministic");
for (const id of [...L.services.keys(), ...L.modules.keys()]) assert.ok(ad.abs.has(id), `${id} placed`);
const ids = [...L.services.keys()];
for (let i = 0; i < ids.length; i++) for (let j = i + 1; j < ids.length; j++) {
  const a = ad.abs.get(ids[i])!, b = ad.abs.get(ids[j])!;
  assert.ok(Math.hypot(a.x - b.x, a.y - b.y) >= (L.services.get(ids[i])!.r + L.services.get(ids[j])!.r) * 0.9, `${ids[i]} and ${ids[j]} apart`);
}

// and it stays within the camera's box, so the morph never leaves the screen
for (const [id, d] of L.services) {
  const p = ad.abs.get(id)!;
  assert.ok(p.x - d.r >= L.box.x[0] - 1 && p.x + d.r <= L.box.x[1] + 1 && p.y - d.r >= L.box.y[0] - 1 && p.y + d.r <= L.box.y[1] + 1, `${id} in the box`);
}

// a file follows its holder under Adaptive, keeps its own ring seat under Ontology, and is as it was under Network
const base = { x: 5, y: 7 };
const holder = "a/x", d = L.modules.get(holder)!, to = ad.abs.get(holder)!;
assert.deepEqual(posIn(L, ad, "f0", "file", base, holder), { x: base.x + to.x - d.x, y: base.y + to.y - d.y });
assert.deepEqual(posIn(L, ont, "f0", "file", base, holder), ont.files!.get("f0"));
assert.deepEqual(posIn(L, null, "f0", "file", base, holder), base);
assert.deepEqual(posIn(L, ad, "gone", "file", base, "nobody"), base, "an unknown holder leaves the base");
assert.equal(sizeK(null, "module"), 1);
assert.equal(sizeK(ont, "file"), 1);

// the 30-day highlight: a link added in the 30 days up to the date, by the commit that added it
const clock = seqClock([{ seq: 40, ms: 4 * DAY_MS }, { seq: 0, ms: 0 }, { seq: 10, ms: 10 * DAY_MS }, { seq: 20, ms: 100 * DAY_MS }, { seq: 30, ms: 110 * DAY_MS }]);
assert.equal(clock(-1), undefined);
assert.equal(clock(15), 10 * DAY_MS, "the commit at or before the sequence");
assert.deepEqual(recentLinks(s, clock, 115 * DAY_MS), [false, false, true, true, false, false], "added 5 and 15 days before; a link with no sequence is not new");
assert.deepEqual(recentLinks(s, clock, 115 * DAY_MS, 7), [false, false, false, true, false, false]);
assert.deepEqual(recentLinks(s, clock, 5 * DAY_MS).slice(0, 2), [true, false], "links added after the date are not new at it");

// the highlight's removed half: live at the window's start, gone at the date, over the date's nodes
import { goneLinks, windowStart } from "./recent.ts";
{
  const commits = [{ sha: "c0", ms: 0 }, { sha: "c1", ms: 10 * DAY_MS }, { sha: "c2", ms: 50 * DAY_MS }];
  assert.equal(windowStart(commits, 45 * DAY_MS), "c1", "the last commit at or before 30 days back");
  assert.equal(windowStart(commits, 20 * DAY_MS), undefined, "history starts inside the window");
  // now: f0..f6 minus f6, links l0..l3 live, l4 gone, l5 re-added under the same id
  const then = s;
  const keep = 6;
  const now = {
    ...s,
    nodes: Object.fromEntries(Object.entries(s.nodes).map(([k, v]) => [k, (v as unknown[]).slice(0, keep)])) as unknown as GraphSlice["nodes"],
    links: Object.fromEntries(Object.entries(s.links).map(([k, v]) => [k, (v as unknown[]).filter((_, j) => j < 4 || j === 5)])) as unknown as GraphSlice["links"],
  };
  const gone = goneLinks(then, now);
  assert.equal(gone.nodes, now.nodes, "over the date's nodes");
  assert.deepEqual(gone.links.id, [], "l4 (f5 -> f6) joins a file gone by now: nothing to draw");
  const now2 = { ...now, nodes: s.nodes, links: Object.fromEntries(Object.entries(s.links).map(([k, v]) => [k, (v as unknown[]).filter((_, j) => j !== 2)])) as unknown as GraphSlice["links"] };
  const g2 = goneLinks(then, now2);
  assert.deepEqual(g2.links.id, ["l2"], "a link gone with both ends still there is a ghost");
  assert.deepEqual([g2.nodes.id[g2.links.from[0]], g2.nodes.id[g2.links.to[0]]], ["f3", "f5"], "its ends point at the date's nodes");
  assert.deepEqual(goneLinks(now2, now2).links.id, [], "nothing gone, no ghost");
}

// Adaptive on a dense workspace is not Network: 40 services on shelves, each linked to one far across the plane.
// Springs pull each pair together; with the old anchors to the plane, the pairs stayed where Network put them.
{
  const n = 40;
  const dst: Structure = {
    services: Array.from({ length: n }, (_, i) => ({ id: `s${i}`, kind: "service" as const, name: `s${i}`, path: `s${i}`, service: `s${i}` })),
    modules: Array.from({ length: n }, (_, i) => ({ id: `s${i}/m`, kind: "module" as const, name: "m", path: `s${i}/m`, service: `s${i}` })),
  };
  const fn = Array.from({ length: n * 6 }, (_, k) => `s${Math.floor(k / 6)}/m/${k % 6}.ts`);
  const pairs = Array.from({ length: n / 2 }, (_, i) => [i * 6, (i + n / 2) * 6] as const);
  const ds = {
    lod: "file", at: undefined,
    nodes: { id: fn.map((_, i) => `d${i}`), kind: fn.map(() => "file"), name: fn, parent: fn.map(() => -1), children: fn.map(() => 0), size: fn.map(() => 1), x: fn.map(() => 0), y: fn.map(() => 0) },
    links: { id: pairs.map((_, j) => `p${j}`), from: pairs.map((p) => p[0]), to: pairs.map((p) => p[1]), kind: pairs.map(() => "http"), level: pairs.map(() => "exact"), score: pairs.map(() => 1), corrected: pairs.map(() => false), weight: pairs.map(() => 3), added_seq: pairs.map(() => 0), removed_seq: pairs.map(() => -1) },
  } as unknown as GraphSlice;
  const DL = layout(ds, dst);
  const dad = adaptiveAlt(DL, (id) => dst.modules.find((x) => x.id === id)?.service, rollUp(ds, dst, "service"), rollUp(ds, dst, "module"));
  const spread = (P: Map<string, { x: number; y: number }>) => {
    const ps = dst.services.map((x) => P.get(x.id)!);
    const cx = ps.reduce((a, p) => a + p.x, 0) / ps.length, cy = ps.reduce((a, p) => a + p.y, 0) / ps.length;
    return Math.sqrt(ps.reduce((a, p) => a + (p.x - cx) ** 2 + (p.y - cy) ** 2, 0) / ps.length);
  };
  const linked = (P: Map<string, { x: number; y: number }>) => pairs.reduce((a, [i]) => {
    const k = i / 6, p = P.get(`s${k}`)!, q = P.get(`s${k + n / 2}`)!;
    return a + Math.hypot(p.x - q.x, p.y - q.y);
  }, 0) / pairs.length / spread(P);
  const net = new Map([...DL.services].map(([id, d]) => [id, { x: d.x, y: d.y }]));
  assert.ok(linked(dad.abs) < 0.6 * linked(net), `linked services come together: ${linked(dad.abs).toFixed(2)} against Network's ${linked(net).toFixed(2)}`);
  const moved = dst.services.reduce((a, x) => a + Math.hypot(dad.abs.get(x.id)!.x - net.get(x.id)!.x, dad.abs.get(x.id)!.y - net.get(x.id)!.y), 0) / n / spread(net);
  assert.ok(moved > 0.25, `services leave their Network places: ${moved.toFixed(2)} of the spread`);
}
