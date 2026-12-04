// FE-06: the SVG map's model, its roll-ups, domain bundles and the two fixed layouts. Run with `pnpm check`.
import assert from "node:assert/strict";
import type { GraphSlice } from "../../lib/api/types.gen.ts";
import type { Structure } from "./levels.ts";
import { assign } from "./domains.ts";
import { bundle, buildModel, descendants, fanIn, kindsText, levelOf, lift, linkCounts, nodeStates, viewAt, smallDepth, WORKSPACE } from "./graphModel.ts";
import { boxOf, networkLayout, ontologyLayout, seatOf } from "./graphLayout.ts";

const st: Structure = {
  services: [
    { id: "gw", kind: "service", name: "gateway", path: "gateway", service: "gw" },
    { id: "bi", kind: "service", name: "billing", path: "billing", service: "bi" },
    { id: "ca", kind: "service", name: "catalog", path: "catalog", service: "ca" },
  ],
  modules: [
    { id: "bi/pay", kind: "module", name: "pay", path: "billing/pay", service: "bi" },
    { id: "bi/inv", kind: "module", name: "inv", path: "billing/inv", service: "bi" },
    { id: "ca/q", kind: "module", name: "q", path: "catalog/q", service: "ca" },
  ],
};
// files: [name, kind-of-link-to-next]. Links by index.
const names = ["gateway/main.ts", "billing/pay/charge.ts", "billing/pay/refund.ts", "billing/inv/make.ts", "billing/index.ts", "catalog/q/find.ts", "catalog/q/cache.ts"];
const L = [
  [0, 1, "http", 1], [0, 3, "http", 1], [0, 5, "http", 1], [1, 2, "imports", 1], [1, 3, "imports", 1],
  [3, 5, "event", 0.5], [4, 1, "imports", 1], [5, 6, "imports", 1], [2, 5, "event", 0.2],
] as const;
const s: GraphSlice = {
  lod: "file", at: undefined as never,
  nodes: { id: names.map((_, i) => `f${i}`), kind: names.map(() => "file"), name: names, parent: names.map(() => -1), children: names.map(() => 0), size: names.map(() => 1), x: names.map(() => 0), y: names.map(() => 0) },
  links: { id: L.map((_, j) => `l${j}`), from: L.map((l) => l[0]), to: L.map((l) => l[1]), kind: L.map((l) => l[2]), level: L.map(() => "exact"), score: L.map((l) => l[3]), corrected: L.map((_, j) => j === 3), weight: L.map(() => 1), added_seq: L.map((_, j) => j), removed_seq: L.map(() => -1) },
} as GraphSlice;

const m = buildModel(st, s);
// the tree: workspace > service > module > file, with file counts rolled up; a loose file sits under its service
assert.equal(m.byId.get("bi")!.files, 4);
assert.equal(m.byId.get("bi/pay")!.files, 2);
assert.equal(m.byId.get("f4")!.parent, "bi");
assert.equal(m.byId.get("f0")!.service, "gw");
assert.deepEqual([...descendants(m, "bi/pay")].sort(), ["bi/pay", "f1", "f2"]);
assert.equal(lift(m, m.file[1], 1), "bi");
assert.equal(lift(m, m.file[1], 2), "bi/pay");
assert.equal(lift(m, m.file[4], 2), "bi", "a loose file folds into its service");
assert.equal(lift(m, m.file[1], 2, new Set(["bi/pay"])), "f1", "an opened module keeps its files");
assert.equal(lift(m, m.file[1], 3), "f1");

// services: links between services, kinds counted, weak links (score under 0.3) hidden by default
const v1 = viewAt(m, s, { depth: 1 });
assert.deepEqual(v1.nodes.sort(), ["bi", "ca", "gw"]);
const e = (k: string) => v1.edges.find((x) => x.key === k)!;
assert.equal(e("gw>bi").count, 2);
assert.deepEqual(e("gw>bi").kinds, { http: 2 });
assert.equal(e("gw>ca").count, 1);
assert.equal(e("bi>ca").count, 1, "the 0.2 link is weak");
assert.equal(viewAt(m, s, { depth: 1, weak: true }).edges.find((x) => x.key === "bi>ca")!.count, 2);
assert.equal(e("bi>ca").best, 0.5);
assert.equal(levelOf(0.95), "exact");
assert.equal(levelOf(0.5), "guessed");
assert.equal(kindsText({ http: 33, event: 8 }), "33 HTTP, 8 events");
assert.equal(kindsText({ imports: 1 }), "1 import");

// modules, and a module opened in place
const v2 = viewAt(m, s, { depth: 2 });
assert.deepEqual(v2.nodes.sort(), ["bi", "bi/inv", "bi/pay", "ca", "ca/q", "gw"].sort());
assert.ok(v2.edges.some((x) => x.key === "gw>bi/pay"));
assert.ok(!v2.edges.some((x) => x.from === x.to));
const open = viewAt(m, s, { depth: 2, open: new Set(["bi/pay"]) });
assert.ok(open.nodes.includes("f1") && open.nodes.includes("f2") && !open.nodes.includes("f3"));
assert.ok(open.edges.some((x) => x.key === "gw>f1"));
const v3 = viewAt(m, s, { depth: 3 });
assert.equal(v3.nodes.length, 13, "services, modules and files all draw at file depth");
assert.equal(v3.nodes.filter((id) => m.byId.get(id)!.kind === "file").length, 7);
assert.equal(v3.edges.length, 8);

// filters: a link kind keeps the nodes it touches; "used by at least" counts what a node receives
const ev = viewAt(m, s, { depth: 1, kind: "event", weak: true });
assert.deepEqual(ev.nodes.sort(), ["bi", "ca"]);
assert.equal(ev.shownCount, 2);
assert.equal(ev.total, 3);
const used2 = viewAt(m, s, { depth: 1, minUsed: 2 });
assert.deepEqual(used2.nodes.sort(), ["bi", "ca"], "gateway receives nothing");
assert.equal(fanIn(v1.edges).get("bi"), 2);

// domain bundles: links between two domains are one line between their hubs; a domain with one line keeps it
const dm = assign([{ id: "gw", name: "gateway", domain: "edge" }, { id: "bi", name: "billing", domain: "money" }, { id: "ca", name: "catalog", domain: "money" }], (id) => ({ bi: 5, ca: 1, gw: 0 })[id] ?? 0);
const b = bundle(v1.edges, dm);
const toMoney = b.find((x) => x.bundle)!;
assert.equal(toMoney.from, "gw");
assert.equal(toMoney.to, "bi", "the busiest service of the domain is its hub");
assert.equal(toMoney.count, 3);
assert.deepEqual(toMoney.kinds, { http: 3 });
assert.equal(toMoney.bundle!.parts, 2);
assert.ok(b.some((x) => x.key === "bi>ca"), "a link inside a domain stays");

// the rail's figure: links touching a node, once each, weak ones left out
const lc = linkCounts(m, s);
assert.equal(lc.get("bi"), 6, "every link with an end in billing");
assert.equal(lc.get("gw"), 3);
assert.equal(lc.get("bi/pay"), 4);
assert.equal(lc.get("ca"), 3);
assert.equal(linkCounts(m, s, true).get("ca"), 4);

// compare: states fold from files up
const diff = { node: names.map((_, i) => (i === 6 ? ("added" as const) : "unchanged" as const)), link: L.map((_, j) => (j === 7 ? ("added" as const) : "unchanged" as const)) };
const states = nodeStates(m, diff.node);
assert.equal(states.get("ca"), "changed");
assert.equal(states.get("ca/q"), "changed");
assert.equal(states.get("bi"), "unchanged");
assert.equal(states.get("f6"), "added");
const cv = viewAt(m, s, { depth: 3, diff });
assert.equal(cv.edges.find((x) => x.key === "f5>f6")!.diff, "added");
const sideA = viewAt(m, s, { depth: 3, diff, only: "a" });
assert.ok(!sideA.nodes.includes("f6") && !sideA.edges.some((x) => x.to === "f6"));

// layouts: every node has a place, the same every time; domains don't overlap; the ontology is rings
const lay = networkLayout(m, dm);
for (const n of m.nodes) assert.ok(lay.pos.has(n.id), `${n.id} has a place`);
assert.deepEqual([...networkLayout(m, dm).pos], [...lay.pos]);
const ds = [...lay.domains.values()];
assert.equal(ds.length, 2);
assert.ok(Math.hypot(ds[0].x - ds[1].x, ds[0].y - ds[1].y) >= ds[0].r + ds[1].r - 1, "domains keep apart");
const onto = ontologyLayout(m);
const rad = (id: string) => { const p = onto.pos.get(id)!; return Math.hypot(p.x / 1.3, p.y); };
assert.ok(rad("gw") < rad("bi/pay") && rad("bi/pay") < rad("f1"));
assert.deepEqual(onto.pos.get(WORKSPACE), { x: 0, y: 0 });
// a file gone by now takes a seat near its holder; with no holder, near the middle
const gone = { id: "zz", kind: "file" as const, name: "billing/pay/old.ts", path: "", parent: "bi/pay", service: "bi", files: 1, idx: 0 };
const at = seatOf(lay, gone), mod = lay.pos.get("bi/pay")!;
assert.ok(Math.hypot(at.x - mod.x, at.y - mod.y) < 60);
// the camera box holds every point at the screen's shape
const box = boxOf([...lay.pos.values()], 90, 1000 / 880);
for (const p of lay.pos.values()) assert.ok(p.x >= box.x && p.x <= box.x + box.w && p.y >= box.y && p.y <= box.y + box.h);
assert.ok(Math.abs(box.w / box.h - 1000 / 880) < 1e-9);
// a small workspace opens at modules; one with no modules at files; a big one at services
assert.equal(smallDepth(m), 2);
const bare = { ...m, nodes: m.nodes.filter((x) => x.kind !== "module"), file: m.file.slice(0, 3) };
assert.equal(smallDepth(bare), 3);
const many = { ...m, nodes: Array.from({ length: 41 }, (_, i) => ({ id: `s${i}`, kind: "service" as const, name: `s${i}`, path: "", parent: WORKSPACE, service: `s${i}`, files: 1, idx: -1 })) };
assert.equal(smallDepth(many), 1);
console.log("graphModel.check: ok");
