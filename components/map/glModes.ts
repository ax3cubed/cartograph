// The WebGL map's Adaptive and Ontology layouts (FE-08, FE-06). The WebGL map's own plane is the index's (levels.ts):
// that is Network. The other two modes are laid out here in the same plane, at the level the board shows for big
// repositories: services and modules. Files never take part in a simulation. Under Ontology they sit on the outer
// ring (graphLayout's ontology, fitted to the plane); under Adaptive each follows its module or service, so a
// module moves with its files. Pure, so `pnpm check` runs it (glModes.check.ts).
import { forceCollide, forceLink, forceManyBody, forceSimulation, forceX, forceY, type SimulationNodeDatum } from "d3-force";
import type { GraphSlice } from "../../lib/api/types.gen.ts";
import type { Model } from "./graphModel.ts";
import { ontologyLayout } from "./graphLayout.ts";
import type { Layout, Pt } from "./levels.ts";

export type GLMode = "network" | "adaptive" | "ontology";

export interface Alt {
  /** Where each service and module sits, in the index's plane. */
  abs: Map<string, Pt>;
  /** Ontology only: where each file sits. Adaptive files follow their holder. */
  files?: Map<string, Pt>;
  /** Ontology packs nodes on rings, so discs shrink to stay apart; 1 under Adaptive. */
  k: { service: number; module: number };
}

const round = (p: Pt): Pt => ({ x: Math.round(p.x * 10) / 10, y: Math.round(p.y * 10) / 10 });
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** Where node `id` is drawn under `alt`; `base` is its place in the index's plane, `holder` the module or service a file sits in. */
export function posIn(L: Layout, alt: Alt | null, id: string, kind: string, base: Pt, holder?: string): Pt {
  if (!alt) return base;
  if (kind === "service" || kind === "module") return alt.abs.get(id) ?? base;
  const f = alt.files?.get(id);
  if (f) return f;
  const a = holder ? alt.abs.get(holder) : undefined;
  const d = holder ? L.modules.get(holder) ?? L.services.get(holder) : undefined;
  return a && d ? { x: base.x + a.x - d.x, y: base.y + a.y - d.y } : base;
}

/** The size factor of a node under `alt` (Ontology shrinks service and module discs). */
export const sizeK = (alt: Alt | null, kind: string) => (!alt ? 1 : kind === "service" ? alt.k.service : kind === "module" ? alt.k.module : 1);

/** Ontology: graphLayout's rings, scaled and centred into the plane's box so the camera does not move. */
export function ontologyAlt(m: Model, L: Layout): Alt {
  const lay = ontologyLayout(m);
  const pts = [...lay.pos].filter(([id]) => m.byId.get(id)?.kind !== "workspace");
  const xs = pts.map(([, p]) => p.x), ys = pts.map(([, p]) => p.y);
  const [x0, x1, y0, y1] = pts.length ? [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)] : [-1, 1, -1, 1];
  const bw = L.box.x[1] - L.box.x[0], bh = L.box.y[1] - L.box.y[0];
  const s = Math.min(bw / Math.max(x1 - x0, 1e-9), bh / Math.max(y1 - y0, 1e-9)) * 0.96;
  const cx = (L.box.x[0] + L.box.x[1]) / 2, cy = (L.box.y[0] + L.box.y[1]) / 2, mx = (x0 + x1) / 2, my = (y0 + y1) / 2;
  const map = ([, p]: [string, Pt]): Pt => round({ x: cx + (p.x - mx) * s, y: cy + (p.y - my) * s });
  const abs = new Map<string, Pt>(), files = new Map<string, Pt>();
  for (const e of pts) {
    const kind = m.byId.get(e[0])!.kind;
    if (kind === "file") files.set(e[0], map(e));
    else abs.set(e[0], map(e));
  }
  // a ring's arc per node bounds a disc; the fan of discs at one kind is the ring's circumference over its count
  const k = (kind: "service" | "module", discs: Map<string, { r: number }>) => {
    const at = [...abs].filter(([id]) => m.byId.get(id)?.kind === kind).map(([, p]) => p);
    if (at.length < 2) return 1;
    const gx = at.reduce((a, p) => a + p.x, 0) / at.length, gy = at.reduce((a, p) => a + p.y, 0) / at.length;
    const ring = at.reduce((a, p) => a + Math.hypot(p.x - gx, p.y - gy), 0) / at.length;
    const maxR = Math.max(1e-9, ...[...discs.values()].map((d) => d.r));
    return clamp((0.45 * 2 * Math.PI * ring) / at.length / maxR, 0.06, 1);
  };
  return { abs, files, k: { service: k("service", L.services), module: k("module", L.modules) } };
}

type SimNode = SimulationNodeDatum & { id: string; r: number; svc: boolean };
/** Modules simulated at most; the rest ride with their service. A tick must stay cheap on a big repository. */
export const MAX_SIM_MODULES = 1200;
const TICKS = 120;

/**
 * Adaptive (README: "links act like springs"): a force simulation over services and modules whose shape comes from
 * the dependencies, started from the plane's own places so the morph from Network is continuous. Modules are pulled
 * to their service, discs do not overlap, dependencies pull services (and modules) together, and a weak pull to the
 * box's middle keeps the map in one piece. No node is held at its Network place: with that anchor a dense
 * workspace, where every node already sits near its place, came out looking like Network. `parentOf` gives a
 * module's service; `svc` and `mod` are the rolled-up levels (links by id). The SVG map's Adaptive is the same idea
 * (graphLayout.ts `adaptiveSim`) in its own units.
 */
export function adaptiveAlt(L: Layout, parentOf: (module: string) => string | undefined, svc: GraphSlice, mod: GraphSlice): Alt {
  const nodes: SimNode[] = [];
  for (const [id, d] of L.services) nodes.push({ id, r: d.r, svc: true, x: d.x, y: d.y });
  const mods = [...L.modules].sort((a, b) => b[1].r - a[1].r || (a[0] < b[0] ? -1 : 1)).slice(0, MAX_SIM_MODULES);
  for (const [id, d] of mods) nodes.push({ id, r: d.r * 0.6, svc: false, x: d.x, y: d.y });
  const by = new Map(nodes.map((n) => [n.id, n]));
  type Lk = { source: string; target: string; dist: number; s: number };
  const links: Lk[] = [];
  for (const n of nodes) {
    const p = n.svc ? undefined : parentOf(n.id);
    const sv = p ? by.get(p) : undefined;
    if (sv) links.push({ source: n.id, target: sv.id, dist: sv.r * 0.5, s: 0.4 });
  }
  const dep = (s: GraphSlice) => {
    for (let j = 0; j < s.links.id.length; j++) {
      const a = s.nodes.id[s.links.from[j]], b = s.nodes.id[s.links.to[j]];
      const na = by.get(a), nb = by.get(b);
      // a busier line is a stiffer, shorter spring
      if (na && nb) links.push({ source: a, target: b, dist: (na.r + nb.r) * 1.2, s: Math.min(0.6, 0.15 + 0.08 * Math.log2(1 + s.links.weight[j])) });
    }
  };
  dep(svc);
  dep(mod);
  const [x0, x1, y0, y1] = [L.box.x[0], L.box.x[1], L.box.y[0], L.box.y[1]];
  const sim = forceSimulation(nodes)
    .force("charge", forceManyBody<SimNode>().strength((d) => -(d.svc ? 3 : 0.5) * d.r))
    .force("link", forceLink<SimNode, Lk & SimulationNodeDatum>(links as never).id((d) => d.id).distance((l) => (l as unknown as Lk).dist).strength((l) => (l as unknown as Lk).s))
    .force("collide", forceCollide<SimNode>((d) => d.r * (d.svc ? 1.02 : 1.15) + 2))
    .force("x", forceX<SimNode>((x0 + x1) / 2).strength(0.03))
    .force("y", forceY<SimNode>((y0 + y1) / 2).strength(0.03))
    .alpha(1).alphaDecay(1 - Math.pow(0.001, 1 / TICKS)).stop();
  // the camera's box is fixed, so nodes are held inside it: the simulation rearranges the packing, it does not grow it
  const hold = (n: SimNode) => {
    const r = Math.min(n.r, (x1 - x0) / 2, (y1 - y0) / 2);
    n.x = Math.min(x1 - r, Math.max(x0 + r, n.x!));
    n.y = Math.min(y1 - r, Math.max(y0 + r, n.y!));
  };
  for (let i = 0; i < TICKS; i++) { sim.tick(); nodes.forEach(hold); }
  const abs = new Map<string, Pt>();
  for (const n of nodes) abs.set(n.id, round({ x: n.x!, y: n.y! }));
  // modules left out of the simulation keep their offset inside their service
  for (const [id, d] of L.modules) {
    if (abs.has(id)) continue;
    const p = parentOf(id), a = p ? abs.get(p) : undefined, sd = p ? L.services.get(p) : undefined;
    if (a && sd) abs.set(id, round({ x: d.x + a.x - sd.x, y: d.y + a.y - sd.y }));
  }
  return { abs, k: { service: 1, module: 1 } };
}
