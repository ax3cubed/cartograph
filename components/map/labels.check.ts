// FE-06: the SVG map's labels never cover one another. Run with `pnpm check`.
import assert from "node:assert/strict";
import { placeLabels, spot, type LabelIn } from "./labels.ts";

const lab = (id: string, x: number, y: number, prio: number, o: Partial<LabelIn> = {}): LabelIn => ({ id, x, y, r: 10, lines: [id], size: 12, lh: 14, prio, ...o });
const boxOf = (l: LabelIn, side: Parameters<typeof spot>[1]) => spot(l, side, 4).box;
const overlap = (a: ReturnType<typeof boxOf>, b: ReturnType<typeof boxOf>) => a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1;

// a service and the module drawn just under it: both labels below would cross. The service keeps "below"; the
// module goes somewhere else, and the two boxes are apart
const svc = lab("payments-api", 0, 0, 3, { r: 20, lines: ["payments-", "api"], size: 13, lh: 13 });
const mod = lab("handlers", 45, 30, 2);
const out = placeLabels([mod, svc], [{ id: "payments-api", x: 0, y: 0, r: 20 }], 4);
assert.equal(out.get("payments-api")!.side, "below", "the hub keeps its place");
const ms = out.get("handlers");
assert.ok(ms, "the module still has a label");
assert.notEqual(ms!.side, "below");
assert.ok(!overlap(boxOf(svc, "below"), boxOf(mod, ms!.side)), "the two labels don't cross");

// a module sitting on its service's dot still gets a label (its own spot can't leave that dot)
const onTop = placeLabels([svc, lab("core", 3, 2, 2)], [{ id: "payments-api", x: 0, y: 0, r: 20 }], 4);
assert.ok(onTop.has("core"));
assert.ok(!overlap(boxOf(svc, "below"), boxOf(lab("core", 3, 2, 2), onTop.get("core")!.side)));

// no free side: the lower one is left out, unless it is pointed at
const crowd = [lab("a", 0, 0, 3), lab("b", 0, 0, 1), lab("c", 0, 0, 1, { force: true }), lab("d", 0, 0, 2), lab("e", 0, 0, 2), lab("f", 0, 0, 2)];
const c1 = placeLabels(crowd, [], 4);
assert.ok(c1.has("c") && c1.has("a"), "a hovered label always shows, and the busier one");
assert.ok(!c1.has("b"));
// no two placed labels overlap, on a dense grid
const grid: LabelIn[] = [];
for (let i = 0; i < 20; i++) for (let j = 0; j < 20; j++) grid.push(lab(`n${i}-${j}`, i * 30, j * 30, (i * 7 + j * 3) % 5));
const g = placeLabels(grid, [], 4);
const placed = grid.filter((l) => g.has(l.id)).map((l) => boxOf(l, g.get(l.id)!.side));
for (let i = 0; i < placed.length; i++) for (let j = i + 1; j < placed.length; j++) assert.ok(!overlap(placed[i], placed[j]), `labels ${i} and ${j} apart`);
assert.ok(placed.length > 40, `a dense grid still names many: ${placed.length}`);
assert.deepEqual([...placeLabels(grid, [], 4)], [...g], "deterministic");

// the preferred sides are tried first (the ontology's files read outward)
assert.equal(placeLabels([lab("f", -50, 0, 1, { sides: ["left", "right"] })], [], 4).get("f")!.anchor, "end");

// a name keeps off dots at its own level or above, and may cross a lower one (names are drawn over every dot)
{
  const hubL = lab("orders", 0, 0, 3, { r: 20, rank: 1 });
  assert.equal(placeLabels([hubL], [{ id: "m", x: 0, y: 34, r: 8, rank: 2 }], 4).get("orders")!.side, "below", "a service's name crosses a module's dot");
  const modL = lab("m2", 60, 0, 2, { rank: 2 });
  assert.notEqual(placeLabels([modL], [{ id: "m3", x: 60, y: 22, r: 8, rank: 2 }], 4).get("m2")?.side, "below", "a module's name keeps off another module");
}
console.log("labels.check: ok");
