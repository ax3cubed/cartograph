// The SVG map's model (FE-06): the workspace as a tree (workspace > service > module > file) built from the index's
// structure and one file slice, and the links rolled up to a depth with their kinds counted. Pure functions over
// typed data, so `pnpm check` runs them (graphModel.check.ts). The old Graph.tsx read a bundled demo workspace; this
// reads what the binary serves, and every name and path stays text.
import type { GraphSlice } from "../../lib/api/types.gen.ts";
import { owners, type DiffState, type Structure } from "./levels.ts";
import type { DomainMap } from "./domains.ts";

export type Kind = "workspace" | "service" | "module" | "file";
/** 1 services, 2 modules, 3 files: the three levels of detail (board 00). */
export type Depth = 1 | 2 | 3;
export const RANK: Record<Kind, number> = { workspace: 0, service: 1, module: 2, file: 3 };
export const WORKSPACE = "workspace";
/** Links under this score are hidden unless "Show weak links" is on (DESIGN.md link encoding). */
export const HIDDEN_BELOW = 0.3;

export interface MNode {
  id: string;
  kind: Kind;
  name: string;
  path: string;
  parent: string | null;
  /** The owning service's id; "" for the workspace and for a file in no service. */
  service: string;
  /** Files under it in the slice. */
  files: number;
  /** Index in the slice, for a file; -1 otherwise. */
  idx: number;
}

export interface Model {
  nodes: MNode[];
  byId: Map<string, MNode>;
  kids: Map<string, string[]>;
  /** Slice index of file -> its node. */
  file: MNode[];
}

const base = (p: string) => p.slice(p.lastIndexOf("/") + 1) || p;
export const shortName = (n: MNode) => (n.kind === "file" ? base(n.name) : n.name);

export function buildModel(st: Structure, s: GraphSlice, own = owners(s, st)): Model {
  const nodes: MNode[] = [{ id: WORKSPACE, kind: "workspace", name: "workspace", path: "", parent: null, service: "", files: s.nodes.id.length, idx: -1 }];
  const byId = new Map<string, MNode>([[WORKSPACE, nodes[0]]]);
  const add = (n: MNode) => { nodes.push(n); byId.set(n.id, n); return n; };
  for (const v of st.services) add({ id: v.id, kind: "service", name: v.name, path: v.path, parent: WORKSPACE, service: v.id, files: 0, idx: -1 });
  for (const m of st.modules) add({ id: m.id, kind: "module", name: m.name, path: m.path, parent: byId.has(m.service) ? m.service : WORKSPACE, service: m.service, files: 0, idx: -1 });
  const file: MNode[] = [];
  for (let i = 0; i < s.nodes.id.length; i++) {
    const mod = own.module[i] >= 0 ? st.modules[own.module[i]] : null, svc = own.service[i] >= 0 ? st.services[own.service[i]] : null;
    const parent = mod?.id ?? svc?.id ?? WORKSPACE;
    const n = add({ id: s.nodes.id[i], kind: "file", name: s.nodes.name[i], path: s.nodes.name[i], parent, service: svc?.id ?? "", files: 1, idx: i });
    file.push(n);
    for (let p = byId.get(parent); p && p.id !== WORKSPACE; p = p.parent ? byId.get(p.parent) : undefined) p.files++;
  }
  const kids = new Map<string, string[]>();
  for (const n of nodes) if (n.parent) (kids.get(n.parent) ?? kids.set(n.parent, []).get(n.parent)!).push(n.id);
  for (const list of kids.values()) list.sort((a, b) => (byId.get(a)!.name < byId.get(b)!.name ? -1 : 1));
  return { nodes, byId, kids, file };
}

/** A node and everything under it. */
export function descendants(m: Model, id: string): Set<string> {
  const out = new Set<string>([id]);
  const walk = (k: string) => { for (const c of m.kids.get(k) ?? []) { out.add(c); walk(c); } };
  walk(id);
  return out;
}

/** The node that stands for file `n` at `depth`: itself, its module, or its service. A module opened in place keeps its files. */
export function lift(m: Model, n: MNode, depth: Depth, open?: ReadonlySet<string>): string {
  if (depth === 3) return n.id;
  const p = m.byId.get(n.parent ?? "");
  if (depth === 2) {
    if (p?.kind === "module") return open?.has(p.id) ? n.id : p.id;
    return n.service; // a loose file folds into its service
  }
  return n.service;
}

export interface MEdge {
  key: string;
  from: string;
  to: string;
  count: number;
  /** Link count by kind (imports, calls, http, event, db). */
  kinds: Record<string, number>;
  /** Best score in the line. */
  best: number;
  cross: boolean;
  /** An override touched at least one link in the line. */
  fixed: boolean;
  /** Indices into the slice's links. */
  ids: number[];
  /** Compare (I4): the state of the line. */
  diff?: DiffState;
  /** A bundle of service links between two domains, drawn between their hubs. */
  bundle?: { fromDomain: string; toDomain: string; parts: number };
}

export interface View {
  /** Node ids drawn at this depth, under the filters. */
  nodes: string[];
  edges: MEdge[];
  /** Nodes at this depth before the filters, and after. */
  total: number;
  shownCount: number;
}

export interface ViewOpts {
  depth: Depth;
  open?: ReadonlySet<string>;
  kind?: string;
  weak?: boolean;
  minUsed?: number;
  /** Compare: the state of each file and link of the (union) slice, and which side a pane keeps. */
  diff?: { node: DiffState[]; link: DiffState[] };
  only?: "a" | "b" | null;
  /** Show the workspace root (the ontology's centre). */
  root?: boolean;
}

const fold = (xs: DiffState[]): DiffState =>
  xs.every((x) => x === "added") ? "added" : xs.every((x) => x === "removed") ? "removed" : xs.every((x) => x === "unchanged") ? "unchanged" : "changed";

/** The nodes and rolled-up links drawn at a depth, under the kind filter, the weak-link rule and "used by at least". */
export function viewAt(m: Model, s: GraphSlice, o: ViewOpts): View {
  const { depth } = o, open = o.open ?? new Set<string>();
  const keepN = (i: number) => !o.only || !o.diff || (o.only === "a" ? o.diff.node[i] !== "added" : o.diff.node[i] !== "removed");
  const keepL = (j: number) => !o.only || !o.diff || (o.only === "a" ? o.diff.link[j] !== "added" : o.diff.link[j] !== "removed");
  // a holder is drawn when it has a file at this date; a pane of a side-by-side drops the side's own absences
  const present = new Set<string>();
  const holders = new Map<string, DiffState[]>();
  m.file.forEach((f) => {
    if (!keepN(f.idx)) return;
    const h = lift(m, f, depth, open);
    if (!h) return;
    present.add(h);
    if (o.diff) (holders.get(h) ?? holders.set(h, []).get(h)!).push(o.diff.node[f.idx]);
  });
  for (const id of open) if (depth === 2 && m.byId.get(id)?.files) present.add(id); // an opened module stays, with its files
  const edges = new Map<string, MEdge>();
  const states = new Map<string, DiffState[]>();
  for (let j = 0; j < s.links.id.length; j++) {
    if (!keepL(j) || (o.kind && o.kind !== "all" && s.links.kind[j] !== o.kind)) continue;
    if (!o.weak && s.links.score[j] < HIDDEN_BELOW) continue;
    const fa = m.file[s.links.from[j]], fb = m.file[s.links.to[j]];
    if (!fa || !fb || !keepN(fa.idx) || !keepN(fb.idx)) continue;
    const a = lift(m, fa, depth, open), b = lift(m, fb, depth, open);
    if (!a || !b || a === b) continue;
    const key = `${a}>${b}`;
    const e = edges.get(key) ?? { key, from: a, to: b, count: 0, kinds: {}, best: 0, cross: false, fixed: false, ids: [] };
    const w = Math.max(1, s.links.weight[j]);
    e.count += w;
    const kd = s.links.kind[j];
    e.kinds[kd] = (e.kinds[kd] ?? 0) + w;
    e.best = Math.max(e.best, s.links.score[j]);
    if (fa.service !== fb.service) e.cross = true;
    if (s.links.corrected[j]) e.fixed = true;
    e.ids.push(j);
    edges.set(key, e);
    if (o.diff) (states.get(key) ?? states.set(key, []).get(key)!).push(o.diff.link[j]);
  }
  if (o.diff) for (const [k, e] of edges) e.diff = fold(states.get(k)!);
  const drawn = (n: MNode) => {
    if (n.kind === "workspace") return !!o.root;
    if (n.kind === "file") return keepN(n.idx) && (depth === 3 || (depth === 2 && open.has(n.parent ?? "")));
    return RANK[n.kind] <= depth && n.files > 0;
  };
  const at = m.nodes.filter(drawn);
  // what stands for files at this depth: the nodes of the depth, plus a service whose files sit in no module
  const level = at.filter((n) => present.has(n.id) && (n.kind !== "file" || depth === 3));
  const used = new Map<string, number>(), touched = new Set<string>();
  for (const e of edges.values()) { used.set(e.to, (used.get(e.to) ?? 0) + e.count); touched.add(e.from); touched.add(e.to); }
  const filtering = (o.kind && o.kind !== "all") || (o.minUsed ?? 0) > 0;
  const pass = new Set<string>();
  for (const n of level) {
    if (!filtering) { pass.add(n.id); continue; }
    if ((used.get(n.id) ?? 0) >= (o.minUsed ?? 0) && (!o.kind || o.kind === "all" || touched.has(n.id))) pass.add(n.id);
  }
  // opened files of a module that passes stay; every ancestor of a passing node stays
  for (const n of at) if (n.kind === "file" && depth < 3 && open.has(n.parent ?? "") && pass.has(n.parent ?? "")) pass.add(n.id);
  for (const id of [...pass]) for (let p = m.byId.get(id)?.parent; p; p = m.byId.get(p)?.parent) pass.add(p);
  const nodes = at.filter((n) => n.kind === "workspace" || pass.has(n.id)).map((n) => n.id);
  const ok = new Set(nodes);
  return { nodes, edges: [...edges.values()].filter((e) => ok.has(e.from) && ok.has(e.to)), total: level.length, shownCount: level.filter((n) => pass.has(n.id)).length };
}

/** Compare (I4): the state of each rolled-up node, from its files. */
export function nodeStates(m: Model, diff: DiffState[]): Map<string, DiffState> {
  const by = new Map<string, DiffState[]>();
  for (const f of m.file) for (let p: MNode | undefined = f; p && p.id !== WORKSPACE; p = p.parent ? m.byId.get(p.parent) : undefined) (by.get(p.id) ?? by.set(p.id, []).get(p.id)!).push(diff[f.idx]);
  return new Map([...by].map(([id, xs]) => [id, fold(xs)]));
}

/**
 * Domain bundles (board 00): at service level, the links between two domains draw as one line between their hubs,
 * width proportional to the square root of the count. Links inside a domain stay as they are.
 */
export function bundle(edges: MEdge[], dm: DomainMap): MEdge[] {
  const out: MEdge[] = [], by = new Map<string, { b: MEdge; members: MEdge[] }>();
  for (const e of edges) {
    const da = dm.domainOf(e.from), db = dm.domainOf(e.to);
    if (!da || !db || da.id === db.id) { out.push(e); continue; }
    const key = `${da.id}>${db.id}`;
    const slot = by.get(key) ?? { members: [], b: { key: `bundle:${key}`, from: dm.hub(da.id) ?? e.from, to: dm.hub(db.id) ?? e.to, count: 0, kinds: {}, best: 0, cross: true, fixed: false, ids: [], bundle: { fromDomain: da.id, toDomain: db.id, parts: 0 } } };
    const b = slot.b;
    slot.members.push(e);
    b.count += e.count;
    for (const [k, v] of Object.entries(e.kinds)) b.kinds[k] = (b.kinds[k] ?? 0) + v;
    b.best = Math.max(b.best, e.best);
    b.fixed ||= e.fixed;
    b.ids.push(...e.ids);
    b.bundle!.parts++;
    if (e.diff) b.diff = !b.diff ? e.diff : b.diff === e.diff ? b.diff : "changed";
    by.set(key, slot);
  }
  // a bundle that holds one line is that line
  for (const { b, members } of by.values()) out.push(members.length === 1 ? members[0] : b);
  return out;
}

/** "33 HTTP, 8 events": a line's kinds in words, most first. */
export const KIND_WORDS: Record<string, [string, string]> = { imports: ["import", "imports"], calls: ["call", "calls"], http: ["HTTP", "HTTP"], event: ["event", "events"], db: ["database", "database"] };
export function kindsText(kinds: Record<string, number>): string {
  return Object.entries(kinds).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))
    .map(([k, n]) => `${n} ${(KIND_WORDS[k] ?? [k, k])[n === 1 ? 0 : 1]}`).join(", ");
}

/** The line's confidence word from its best score (DESIGN.md: exact from 0.90, likely from 0.60). */
export const levelOf = (best: number) => (best >= 0.9 ? "exact" : best >= 0.6 ? "likely" : "guessed");

/** Fan-in per node over a set of edges. */
export function fanIn(edges: MEdge[]): Map<string, number> {
  const m = new Map<string, number>();
  for (const e of edges) m.set(e.to, (m.get(e.to) ?? 0) + e.count);
  return m;
}

/** Links touching each node: a link counts once for every node that holds one of its ends (the rail's figure). */
export function linkCounts(m: Model, s: GraphSlice, weak = false): Map<string, number> {
  const out = new Map<string, number>();
  const up = (f: MNode | undefined, into: Set<string>) => { for (let p = f; p && p.id !== WORKSPACE; p = p.parent ? m.byId.get(p.parent) : undefined) into.add(p.id); };
  for (let j = 0; j < s.links.id.length; j++) {
    if (!weak && s.links.score[j] < HIDDEN_BELOW) continue;
    const ids = new Set<string>();
    up(m.file[s.links.from[j]], ids);
    up(m.file[s.links.to[j]], ids);
    for (const id of ids) out.set(id, (out.get(id) ?? 0) + 1);
  }
  return out;
}

/** The shallowest depth a workspace opens at: services alone only when there are too many holders to read at once. */
export const SMALL = 40, SMALL_FILES = 60;
export function smallDepth(m: Model): Depth {
  let holders = 0, modules = 0;
  for (const n of m.nodes) if ((n.kind === "service" || n.kind === "module") && n.files > 0) { holders++; if (n.kind === "module") modules++; }
  if (holders > SMALL) return 1;
  return modules > 0 ? 2 : m.file.length <= SMALL_FILES ? 3 : 2;
}
