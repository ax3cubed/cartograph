// The SVG map's two fixed layouts (the third, Adaptive, is a force simulation in ModeMap that starts from these).
// Both are computed from the workspace now, never from the date on the slider, so a node keeps its place while the
// date moves (I2), and both are deterministic: the same index gives the same positions every time it is opened.
//   Network   domains round an ellipse; inside a domain its services, hub first; round a service its modules; round a
//             module its files on a sunflower. Board 00's first board.
//   Ontology  the hierarchy as rings: services inside, then modules, then files, each at the mean angle of its files.
// Units are the old map's: a screen of about 1000 across at the first fit. Pure, so `pnpm check` runs them.
import { RANK, WORKSPACE, type MNode, type Model } from "./graphModel.ts";
import type { DomainMap } from "./domains.ts";

export type Pt = { x: number; y: number };
export type Box = { x: number; y: number; w: number; h: number };
const GOLDEN = Math.PI * (3 - Math.sqrt(5));
const hash = (s: string) => { let h = 2166136261; for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619); return h >>> 0; };
const round = (p: Pt): Pt => ({ x: Math.round(p.x * 10) / 10, y: Math.round(p.y * 10) / 10 }); // server and client agree

export interface Layout {
  pos: Map<string, Pt>;
  /** Network only: where each domain sits and how far it reaches, for its label and its bundles. */
  domains: Map<string, Pt & { r: number }>;
}

const FILE_STEP = 7;
/** A file's seat round a module (or a service, for a loose file): a sunflower by rank. */
const seat = (c: Pt, k: number): Pt => { const r = FILE_STEP * Math.sqrt(k + 0.5), a = k * GOLDEN; return { x: c.x + r * Math.cos(a), y: c.y + r * Math.sin(a) }; };

/** Circles placed greedily on a spiral from the middle, largest first: nothing overlaps and the group stays round. */
function pack(items: { r: number }[], gap: number): Pt[] {
  const order = items.map((_, i) => i).sort((a, b) => items[b].r - items[a].r || a - b);
  const placed: (Pt & { r: number })[] = [], out: Pt[] = new Array(items.length);
  for (const i of order) {
    const r = items[i].r;
    let p: Pt = { x: 0, y: 0 };
    for (let k = 0; ; k++) {
      const rr = 7 * Math.sqrt(k), a = k * GOLDEN;
      p = { x: rr * Math.cos(a), y: rr * Math.sin(a) };
      if (placed.every((q) => Math.hypot(q.x - p.x, q.y - p.y) >= q.r + r + gap)) break;
    }
    placed.push({ ...p, r });
    out[i] = p;
  }
  return out;
}

const filesOf = (m: Model, id: string) => m.byId.get(id)?.files ?? 0;

export function networkLayout(m: Model, dm: DomainMap): Layout {
  const pos = new Map<string, Pt>([[WORKSPACE, { x: 0, y: 0 }]]);
  const services = m.nodes.filter((n) => n.kind === "service");
  // one service: its modules (and a loose-files disc) packed round it
  type Inner = { id: string; r: number; at: Pt[]; items: { id: string; r: number; loose: boolean }[] };
  const inner = new Map<string, Inner>();
  for (const s of services) {
    const mods = (m.kids.get(s.id) ?? []).map((id) => m.byId.get(id)!).filter((n) => n.kind === "module");
    const loose = (m.kids.get(s.id) ?? []).filter((id) => m.byId.get(id)!.kind === "file").length;
    const items = [...mods.map((n) => ({ id: n.id, r: 16 + FILE_STEP * Math.sqrt(filesOf(m, n.id) + 1), loose: false })),
      ...(loose ? [{ id: `${s.id}:loose`, r: 14 + FILE_STEP * Math.sqrt(loose + 1), loose: true }] : [])];
    const at = items.length === 1 ? [{ x: 0, y: 0 }] : pack(items, 14);
    const r = items.length ? Math.max(...items.map((it, i) => Math.hypot(at[i].x, at[i].y) + it.r)) + 26 : 44;
    inner.set(s.id, { id: s.id, r: Math.max(r, 56), at, items });
  }
  // a domain: its services packed, hub first
  const dom = dm.domains.map((d) => d.services.filter((s) => inner.has(s)));
  const names = dm.domains.map((d) => d.id);
  // services the domain map doesn't know (it loads after the structure) share one last group, so none goes missing
  const known = new Set(dom.flat());
  const rest = services.map((s) => s.id).filter((id) => !known.has(id));
  if (rest.length) { dom.push(rest); names.push(WORKSPACE); }
  const packed = dom.map((ids) => { const at = pack(ids.map((id) => ({ r: inner.get(id)!.r })), 20); return { ids, at, r: Math.max(0, ...ids.map((id, i) => Math.hypot(at[i].x, at[i].y) + inner.get(id)!.r)) + 14 }; });
  // domains round an ellipse, the arc each takes in step with its size
  const centres: Pt[] = packed.map(() => ({ x: 0, y: 0 }));
  if (packed.length > 1) {
    const arc = packed.map((p) => 2 * p.r + 40), total = arc.reduce((a, b) => a + b, 0);
    const R = Math.max(total / (2 * Math.PI), Math.max(...packed.map((p) => p.r)) * (packed.length === 2 ? 1.2 : 1));
    let acc = 0;
    packed.forEach((p, i) => {
      const a = ((acc + arc[i] / 2) / total) * 2 * Math.PI - Math.PI / 2;
      acc += arc[i];
      centres[i] = { x: Math.cos(a) * R * 1.25, y: Math.sin(a) * R };
    });
  }
  const domains = new Map<string, Pt & { r: number }>();
  packed.forEach((p, i) => {
    domains.set(names[i], { ...round(centres[i]), r: p.r });
    p.ids.forEach((id, k) => {
      const sc = { x: centres[i].x + p.at[k].x, y: centres[i].y + p.at[k].y };
      pos.set(id, round(sc));
      const inn = inner.get(id)!;
      inn.items.forEach((it, j) => {
        const mc = { x: sc.x + inn.at[j].x, y: sc.y + inn.at[j].y };
        if (!it.loose) pos.set(it.id, round(mc));
        const files = it.loose ? (m.kids.get(id) ?? []).filter((f) => m.byId.get(f)!.kind === "file") : (m.kids.get(it.id) ?? []);
        [...files].sort((a, b) => hash(a) - hash(b) || (a < b ? -1 : 1)).forEach((f, r) => pos.set(f, round(seat(mc, r))));
      });
    });
  });
  // files in no service sit round the middle
  m.nodes.filter((n) => n.kind === "file" && !pos.has(n.id)).forEach((n, k) => pos.set(n.id, round(seat({ x: 0, y: 0 }, k))));
  return { pos, domains };
}

export function ontologyLayout(m: Model): Layout {
  const pos = new Map<string, Pt>([[WORKSPACE, { x: 0, y: 0 }]]);
  const leaves = m.nodes.filter((n) => n.kind === "file").sort((a, b) => (a.service < b.service ? -1 : a.service > b.service ? 1 : a.parent! < b.parent! ? -1 : a.parent! > b.parent! ? 1 : a.name < b.name ? -1 : 1));
  const ang = new Map<string, number>();
  leaves.forEach((f, i) => ang.set(f.id, (i / Math.max(1, leaves.length)) * Math.PI * 2 - Math.PI / 2 + 0.08));
  const mean = (n: MNode): number | undefined => {
    const a = (m.kids.get(n.id) ?? []).map((c) => ang.get(c) ?? mean(m.byId.get(c)!)).filter((x): x is number => x !== undefined);
    return a.length ? a.reduce((s, x) => s + x, 0) / a.length : undefined;
  };
  for (const rank of [2, 1]) for (const n of m.nodes) if (RANK[n.kind] === rank) { const a = mean(n); if (a !== undefined) ang.set(n.id, a); }
  const Rf = Math.max(330, leaves.length * 1.1);
  const R: Record<string, number> = { service: Rf * 0.36, module: Rf * 0.68, file: Rf };
  for (const n of m.nodes) {
    if (n.kind === "workspace") continue;
    const a = ang.get(n.id) ?? (hash(n.id) % 628) / 100;
    pos.set(n.id, round({ x: Math.cos(a) * R[n.kind] * 1.3, y: Math.sin(a) * R[n.kind] }));
  }
  return { pos, domains: new Map() };
}

/** The box round a set of points, padded; `ratio` (width / height) widens it to a screen's shape. */
export function boxOf(pts: Pt[], pad = 90, ratio = 1000 / 880): Box {
  if (!pts.length) return { x: -500, y: -440, w: 1000, h: 880 };
  const xs = pts.map((p) => p.x), ys = pts.map((p) => p.y);
  const x0 = Math.min(...xs) - pad, x1 = Math.max(...xs) + pad, y0 = Math.min(...ys) - pad, y1 = Math.max(...ys) + pad;
  const w = Math.max(x1 - x0, (y1 - y0) * ratio, 400), h = w / ratio;
  return { x: (x0 + x1) / 2 - w / 2, y: (y0 + y1) / 2 - h / 2, w, h };
}

/** A file or module missing from the layout (gone by now) takes a seat by its hash round its holder. */
export function seatOf(layout: Layout, n: MNode): Pt {
  const own = layout.pos.get(n.id);
  if (own) return own;
  const parent = n.parent ? layout.pos.get(n.parent) : undefined;
  return seat(parent ?? { x: 0, y: 0 }, hash(n.id) % 48);
}
