"use client";

// FE-08: the map in WebGL, sigma 4 over graphology, for workspaces past I1's 2,000 drawn elements (the SVG map in
// LiveMap stays below that). One graph per level of detail, swapped as the camera crosses board 00's zoom marks and
// kept for the last 3 levels visited; every level shares one bounding box, so a swap never moves the camera. The
// canvas is aria-hidden: the table (FE-12) is its accessible twin. sigma loads on first use, so pages without a map
// don't carry it.
import { useEffect, useRef, useState } from "react";
import type Graph from "graphology";
import type Sigma from "sigma";
import type { GraphSlice } from "@/lib/api";
import { motionReduced } from "@/lib/theme";
import { renderPng, type GLExport } from "./share";
import { posIn, sizeK, type Alt, type GLMode } from "./glModes";
import type { DomainMap } from "./domains";
import { bundleWidth, FILE_R, levelFor, placed, placeOf, zoomOf, type DiffState, type Layout, type Level } from "./levels";

export interface GLLevel {
  slice: GraphSlice;
  /** Compare (I4): the state of each node and link. */
  diff?: { node: DiffState[]; link: DiffState[] };
  /** The service each node belongs to, for its hue; and the holder a file sits in, for a seat when it has none. */
  service: (i: number) => string;
  holder?: (i: number) => string;
  /** Side by side: nodes this pane leaves out. */
  hide?: boolean[];
  /** The 30-day highlight: links added in the 30 days up to the date shown. */
  recent?: boolean[];
  /** Its other half: links live at the window's start and gone at the date, over this level's nodes (recent.ts). */
  gone?: GraphSlice;
}

export interface WebGLMapProps {
  /** Null while the data loads: sigma starts anyway, so the first level draws as soon as it arrives. */
  levels: Record<Level, GLLevel> | null;
  L: Layout | null;
  /** Hue of a service id (a CSS colour value or var()). */
  hue: (service: string) => string;
  /** The layout: Network is the index's own plane; the others come from `alt` (glModes.ts) and morph from it. */
  mode: GLMode;
  alt: Alt | null;
  /** Domains, for the bundles and names of "group by domain". */
  dm: DomainMap | null;
  group: boolean;
  /** The 30-day highlight is on. */
  recentOn: boolean;
  /** Nodes kept bright by a trace; the rest are dimmed. */
  trace?: Set<string> | null;
  sel: { level: Level; id: string } | null;
  onSelect: (s: { level: Level; id: string } | null) => void;
  onLevel: (l: Level) => void;
  /** Bumped to fly the camera to `sel`. */
  focus?: number;
  /** WebGL lost and not restored: the map offers the table. */
  onLost: (lost: boolean) => void;
  /** Side by side (I4): panes given one holder share one camera. */
  camera?: { cam?: unknown };
  /** FE-17: filled with a PNG renderer once sigma is up. */
  exporter?: GLExport;
  /** FE-17: a link's level; the camera moves to that level's resting zoom when `n` changes. */
  flyLevel?: { level: Level; n: number };
  /** Hover cards: the node or link under the pointer (page coordinates), or null once it leaves. */
  onHover?: (h: { kind: "node" | "edge"; id: string; level: Level; x: number; y: number } | null) => void;
  /** A line was clicked: its link id at this level (opens the link inspector). */
  onEdge?: (id: string, level: Level) => void;
  /** Right click, long press or the context key on a node. */
  onMenu?: (id: string, level: Level, at: { x: number; y: number }) => void;
  /** Clicking a "+N" module label or disc flies into it: the module id, at the file level. */
  onOpenGroup?: (id: string) => void;
}

/** At most this many files are drawn at once; past it, only the services in view contribute theirs (I1). */
const MAX_FILES = 10_000;
/** sigma's ratio for each level's resting zoom (fit is 50%; levels.ts). */
/** The morph between layouts, and the node count past which it snaps (a frame redraws every node). */
const MORPH_MS = 420;
const MAX_ANIMATED = 3000;
const RATIO: Record<Level, number> = { service: 1, module: 50 / 100, file: 50 / 220 };

type Css = (v: string) => string;
/** Tokens as rgb() strings: sigma takes colours, not var(). Read through a hidden element so any CSS colour works. */
const tokens = (): Css => {
  const cs = getComputedStyle(document.documentElement);
  let probe = document.getElementById("lm-gl-probe");
  if (!probe) {
    probe = document.createElement("i");
    probe.id = "lm-gl-probe";
    probe.style.display = "none";
    document.body.appendChild(probe);
  }
  const el = probe;
  const cache = new Map<string, string>();
  return (v) => {
    let c = cache.get(v);
    if (c === undefined) {
      el.style.color = "";
      el.style.color = v.startsWith("--") ? cs.getPropertyValue(v).trim() : v;
      c = getComputedStyle(el).color || "rgb(128, 128, 128)";
      cache.set(v, c);
    }
    return c;
  };
};
const alpha = (rgb: string, a: number) => rgb.replace(/^rgba?\(([^,]+),([^,]+),([^,)]+).*$/, `rgba($1,$2,$3,${a})`);

const DIFF: Record<DiffState, string> = { added: "--up", removed: "--down", changed: "--warn", unchanged: "--edge" };

// Sigma's graph space is y-up; the layout and the SVG map are y-down. Every y crosses here, so both maps agree.
const flipY = (y: number) => -y;
const flipBox = (b: Layout["box"]) => ({ x: b.x, y: [flipY(b.y[1]), flipY(b.y[0])] as [number, number] });

/** What a graph is built from besides its level: the layout mode, the domains, the modules opened in place. */
interface Ctx {
  mode: GLMode;
  alt: Alt | null;
  dm: DomainMap | null;
  /** Group by domain: bundles at service level and the domain names. */
  group: boolean;
  /** The 30-day highlight is on. */
  recentOn: boolean;
  /** Modules whose files are shown in place at module level ("+N"). */
  open: ReadonlySet<string>;
  /** The file level, for the "+N" counts and the files of opened modules. */
  files: GLLevel | null;
}

/** Nodes that are not data: the disc a node sits in, a domain's name, a module's "+N" button. */
const isSat = (id: string) => /^(ctx|dom|agg):/.test(id);
const CLEAR = "rgba(0,0,0,0)";

/** Every node's place and size under a mode (y flipped for sigma). Satellites ride with the nodes they belong to. */
function targets(g: Graph, L: Layout, c: Pick<Ctx, "alt">) {
  const out = new Map<string, { x: number; y: number; size: number }>();
  g.forEachNode((id, a) => {
    if (a.sat === "dom" || a.sat === "agg") return;
    const p = posIn(L, c.alt, a.ref ?? id, a.kind, { x: a.bx, y: a.by }, a.holder);
    out.set(id, { x: p.x, y: flipY(p.y), size: a.r0 * sizeK(c.alt, a.kind) });
  });
  g.forEachNode((id, a) => {
    if (a.sat === "agg") {
      const t = out.get(a.of);
      if (t) out.set(id, { x: t.x + t.size * 0.85, y: t.y + t.size * 0.85, size: Math.max(t.size * 0.3, a.r0 * 0.25) });
    } else if (a.sat === "dom") {
      const ms = (a.members as string[]).map((m) => out.get(m)).filter((x): x is { x: number; y: number; size: number } => !!x);
      if (ms.length) out.set(id, { x: ms.reduce((q, m) => q + m.x, 0) / ms.length, y: Math.max(...ms.map((m) => m.y + m.size)) + a.pad, size: 0.5 });
    }
  });
  return out;
}

function build(GraphCtor: typeof Graph, lv: GLLevel, level: Level, L: Layout, css: Css, hue: (s: string) => string, cull: ((x: number, y: number, r: number) => boolean) | null, c: Ctx) {
  const g = new GraphCtor({ type: "directed", multi: false, allowSelfLoops: false });
  const s = lv.slice, n = s.nodes;
  const lineW = level === "service" ? 0.35 : level === "module" ? 0.12 : 0.035;
  const where = (b: { x: number; y: number; r: number }, id: string, kind: string, holder?: string) => ({ ...posIn(L, c.alt, id, kind, b, holder), r: b.r });
  // context: the level above, as faint discs the nodes sit in
  if (level !== "service") {
    const seen = new Set<string>();
    for (let i = 0; i < n.id.length; i++) {
      const box = level === "module" ? lv.service(i) : lv.holder?.(i);
      if (!box || seen.has(box)) continue;
      seen.add(box);
      const d = L.modules.get(box) ?? L.services.get(box);
      if (!d) continue;
      const kind = L.modules.has(box) ? "module" : "service";
      const q = posIn(L, c.alt, box, kind, d);
      if (cull && !cull(q.x, q.y, d.r)) continue;
      g.addNode(`ctx:${box}`, { x: q.x, y: flipY(q.y), size: d.r * sizeK(c.alt, kind), color: alpha(css(hue(level === "module" ? box : lv.service(i))), 0.08), ring: 0, zIndex: 0, sat: "ctx", ctx: true, label: "", kind, ref: box, bx: d.x, by: d.y, r0: d.r });
    }
  }
  // the top 12 by fan-in get a label
  const fanIn = new Array<number>(n.id.length).fill(0);
  s.links.to.forEach((t, j) => { fanIn[t] += s.links.weight[j]; });
  const top = new Set([...fanIn.keys()].sort((a, b) => fanIn[b] - fanIn[a] || a - b).slice(0, 12));
  let files = 0;
  const drawn = new Set<string>();
  for (let i = 0; i < n.id.length; i++) {
    const kind = n.kind[i];
    const k = kind === "file" ? "file" : kind === "module" ? "module" : "service";
    // a node the index placed (I2) sits there; the layout seats the rest
    const base = placed(s, i) ? { x: n.x[i], y: n.y[i], r: kind === "file" ? FILE_R : n.size[i] } : placeOf(L, n.id[i], k, lv.holder?.(i));
    const p = where(base, n.id[i], k, lv.holder?.(i));
    if ((cull && !cull(p.x, p.y, p.r)) || lv.hide?.[i]) continue;
    if (kind === "file" && ++files > MAX_FILES) break;
    const st = lv.diff?.node[i];
    const hc = css(hue(lv.service(i)));
    const color = st === "removed" ? alpha(css("--down"), 0.55) : st === "unchanged" ? alpha(hc, 0.35) : st === "added" ? css("--up") : hc;
    const r0 = kind === "file" ? base.r : base.r * (level === "service" ? 0.5 : 0.6);
    const fill = kind === "file" ? color : alpha(color, kind === "service" ? 0.9 : 0.95);
    g.addNode(n.id[i], {
      x: p.x, y: flipY(p.y), size: r0 * sizeK(c.alt, k), color: fill, c0: fill,
      ring: kind === "file" ? 1 : 0, zIndex: 1, kind: k, bx: base.x, by: base.y, r0, holder: lv.holder?.(i),
      label: kind === "file" ? n.name[i].split("/").pop() : n.name[i], top: top.has(i), labelColor: css("--text"),
    });
    drawn.add(n.id[i]);
  }
  // domain names, at service level in the network layout (board 00)
  if (level === "service" && c.dm) {
    for (const d of c.dm.domains) {
      const members = d.services.filter((x) => g.hasNode(x));
      if (!members.length || (c.dm.domains.length < 2 && d.id === "workspace")) continue;
      g.addNode(`dom:${d.id}`, { x: 0, y: 0, size: 0.5, color: CLEAR, ring: 0, zIndex: 0, sat: "dom", label: d.id.toUpperCase(), labelColor: css(hue(d.services[0])), members, pad: (L.box.y[1] - L.box.y[0]) * 0.03, kind: "dom" });
    }
  }
  const eid = (j: number) => s.links.id[j];
  const addEdge = (key: string, a: string, b: string, o: { size: number; color: string; dotted: boolean; dashed?: boolean; lvl?: Level; recent?: boolean; gone?: boolean }) => {
    if (!g.hasNode(a) || !g.hasNode(b) || g.hasEdge(a, b)) return;
    g.addDirectedEdgeWithKey(key, a, b, {
      size: o.size, color: o.color, c0: o.color, lvl: o.lvl, recent: o.recent, gone: o.gone,
      // DESIGN.md link encoding: exact solid, likely dotted, guessed fainter dotted; removed (compare, 30 days) dashed
      dash: o.dashed ? 6 : o.dotted ? 2 : 1e5, gap: o.dashed ? 4 : o.dotted ? 3 : 1, // solid: one dash longer than any line
    });
  };
  const bundles = new Map<string, { a: string; b: string; w: number; js: number[]; recent: boolean }>();
  for (let j = 0; j < s.links.id.length; j++) {
    const a = n.id[s.links.from[j]], b = n.id[s.links.to[j]];
    if (!g.hasNode(a) || !g.hasNode(b) || g.hasEdge(a, b)) continue;
    const st = lv.diff?.link[j];
    const lvl = s.links.level[j];
    const fresh = c.recentOn && !st && !!lv.recent?.[j];
    // domain bundles: links between two domains draw as one line between their hubs, a single link stays itself
    const da = level === "service" && c.group && c.dm ? c.dm.domainOf(a) : undefined, db = level === "service" && c.group && c.dm ? c.dm.domainOf(b) : undefined;
    if (da && db && da.id !== db.id && c.dm!.hub(da.id) && c.dm!.hub(db.id)) {
      const key = `${da.id}>${db.id}`;
      const e = bundles.get(key) ?? { a: c.dm!.hub(da.id)!, b: c.dm!.hub(db.id)!, w: 0, js: [], recent: false };
      e.w += s.links.weight[j]; e.js.push(j); e.recent ||= fresh;
      bundles.set(key, e);
      continue;
    }
    const ec = fresh ? alpha(css("--up"), 0.9) : alpha(css(st ? DIFF[st] : "--edge"), st === "unchanged" ? 0.25 : lvl === "guessed" ? 0.35 : 0.6);
    addEdge(eid(j), a, b, { size: bundleWidth(s.links.weight[j], lineW) * (fresh ? 1.5 : 1), color: ec, dotted: lvl !== "exact", dashed: st === "removed", recent: fresh });
  }
  for (const [key, e] of bundles) {
    if (e.js.length === 1) {
      const j = e.js[0];
      const lvl = s.links.level[j];
      const ec = e.recent ? alpha(css("--up"), 0.9) : alpha(css("--edge"), lvl === "guessed" ? 0.35 : 0.6);
      addEdge(eid(j), n.id[s.links.from[j]], n.id[s.links.to[j]], { size: bundleWidth(s.links.weight[j], lineW), color: ec, dotted: lvl !== "exact", recent: e.recent });
      continue;
    }
    const best = e.js.some((j) => s.links.level[j] === "exact") ? "exact" : "likely";
    addEdge(`bundle:${key}`, e.a, e.b, { size: bundleWidth(e.w, lineW), color: e.recent ? alpha(css("--up"), 0.9) : alpha(css("--edge"), 0.6), dotted: best !== "exact", recent: e.recent });
  }
  // removed in the window: a coral ghost, dashed, where no live line joins the two nodes (or their domains' hubs)
  if (c.recentOn && lv.gone && !lv.diff) {
    const gs = lv.gone;
    for (let j = 0; j < gs.links.id.length; j++) {
      const a = gs.nodes.id[gs.links.from[j]], b = gs.nodes.id[gs.links.to[j]];
      const da = level === "service" && c.group && c.dm ? c.dm.domainOf(a) : undefined, db = level === "service" && c.group && c.dm ? c.dm.domainOf(b) : undefined;
      if (da && db && da.id !== db.id && bundles.has(`${da.id}>${db.id}`)) continue;
      addEdge(`gone:${gs.links.id[j]}`, a, b, { size: bundleWidth(gs.links.weight[j], lineW), color: alpha(css("--down"), 0.6), dotted: false, dashed: true, gone: true });
    }
  }
  // "+N" on a module (board 03): its files, one press away, in place
  if (level === "module" && c.files) {
    const f = c.files, fs = f.slice;
    const count = new Map<string, number>();
    for (let i = 0; i < fs.nodes.id.length; i++) { const h = f.holder?.(i); if (h && drawn.has(h) && !f.hide?.[i]) count.set(h, (count.get(h) ?? 0) + 1); }
    for (const [id, k] of count) {
      const m = g.getNodeAttributes(id);
      if (m.kind !== "module") continue;
      const open = c.open.has(id);
      g.addNode(`agg:${id}`, { x: m.x, y: m.y, size: 1, color: alpha(css("--text"), 0.5), ring: 1, zIndex: 3, sat: "agg", of: id, kind: "agg", r0: m.r0, label: open ? "−" : `+${k}`, labelColor: css("--text"), agg: k });
    }
    if (c.open.size) {
      const placedIn = new Map<number, string>();
      let shown = 0;
      for (let i = 0; i < fs.nodes.id.length && shown < MAX_FILES; i++) {
        const h = f.holder?.(i);
        if (!h || !c.open.has(h) || !drawn.has(h) || f.hide?.[i]) continue;
        const base = placed(fs, i) ? { x: fs.nodes.x[i], y: fs.nodes.y[i], r: FILE_R } : placeOf(L, fs.nodes.id[i], "file", h);
        const p = where(base, fs.nodes.id[i], "file", h);
        // drawn in the text colour: the module under them is the same hue, and a ring of it would not show
        const col = css("--text");
        const id = fs.nodes.id[i];
        if (g.hasNode(id)) continue;
        g.addNode(id, { x: p.x, y: flipY(p.y), size: base.r * 1.5, color: col, c0: col, ring: 1, zIndex: 2, kind: "file", bx: base.x, by: base.y, r0: base.r * 1.5, holder: h, lvl: "file", label: fs.nodes.name[i].split("/").pop(), labelColor: css("--text") });
        placedIn.set(i, h);
        shown++;
      }
      // the lines of opened files: to each other, and to the module that holds the other end
      const end = (i: number) => (placedIn.has(i) ? fs.nodes.id[i] : f.holder?.(i) ?? "");
      for (let j = 0; j < fs.links.id.length; j++) {
        const fa = fs.links.from[j], fb = fs.links.to[j];
        if (!placedIn.has(fa) && !placedIn.has(fb)) continue;
        const a = end(fa), b = end(fb);
        if (!a || !b || a === b) continue;
        const both = placedIn.has(fa) && placedIn.has(fb);
        addEdge(both ? fs.links.id[j] : `o:${a}>${b}`, a, b, { size: bundleWidth(fs.links.weight[j], 0.06), color: alpha(css("--edge"), 0.5), dotted: fs.links.level[j] !== "exact", lvl: both ? "file" : undefined });
      }
    }
  }
  // satellites take their places from the nodes they belong to
  for (const [id, t] of targets(g, L, c)) g.mergeNodeAttributes(id, { x: t.x, y: t.y, size: t.size });
  return g;
}


/** sigma, graphology and sigma's programs, fetched once. LiveMap starts this when the workspace is big enough. */
let libs: Promise<[typeof import("sigma"), typeof import("graphology"), typeof import("sigma/rendering")]> | null = null;
export const loadLibs = () => (libs ??= Promise.all([import("sigma"), import("graphology"), import("sigma/rendering")]));

export default function WebGLMap(p: WebGLMapProps) {
  const box = useRef<HTMLDivElement>(null);
  const S = useRef<{ sigma: Sigma; Graph: typeof Graph; level: Level; cache: Map<string, Graph>; css: Css; open: Set<string>; anim: number } | null>(null);
  const props = useRef(p);
  props.current = p;
  const [ready, setReady] = useState(0);
  const [failed, setFailed] = useState(false);

  // one sigma per mount
  useEffect(() => {
    let dead = false;
    let sigma: Sigma | null = null;
    (async () => {
      const [{ default: SigmaCtor }, { default: GraphCtor }, R] = await loadLibs();
      if (dead || !box.current) return;
      // Files are rings: a fragment layer that keeps the outer band of the disc (DESIGN.md: hollow for files).
      const ring = {
        name: "ring",
        uniforms: [],
        attributes: [{ name: "fillColor", size: 4 as const, type: WebGL2RenderingContext.UNSIGNED_BYTE, normalized: true, source: "color" }, { name: "ring", size: 1 as const, type: WebGL2RenderingContext.FLOAT, source: "ring" }],
        glsl: `
vec4 layer_ring(vec4 v_fillColor, float v_ring) {
  float w = max(1.5 * context.pixelToUV, 0.22 * context.shapeSize);
  float band = smoothstep(-w - context.aaWidth, -w, context.sdf);
  return vec4(v_fillColor.rgb, v_fillColor.a * mix(1.0, band, v_ring));
}`,
      };
      const css = tokens();
      // FE-19: on touch there is no hover, so labels come from the top level and the selection only
      const touch = window.matchMedia("(hover: none)").matches;
      try {
        sigma = new SigmaCtor(new GraphCtor(), box.current, {
          primitives: {
            nodes: {
              shapes: [R.sdfCircle()], variables: { ring: { type: "number", default: 0 } }, layers: [ring],
              label: { font: { family: getComputedStyle(document.body).fontFamily, weight: "600", size: 12 }, margin: 6 },
            },
            edges: { variables: { dash: { type: "number", default: 1 }, gap: { type: "number", default: 0 } }, layers: [R.layerDashed({ dashSize: { attribute: "dash", default: 1, mode: "pixels" }, gapSize: { attribute: "gap", default: 1, mode: "pixels" }, align: 0 })] },
          },
          styles: {
            nodes: {
              x: { attribute: "x" }, y: { attribute: "y" }, size: { attribute: "size" }, color: { attribute: "color" },
              ring: { attribute: "ring", defaultValue: 0 }, zIndex: { attribute: "zIndex", defaultValue: 1 },
              label: { attribute: "label" }, labelColor: { attribute: "labelColor" }, labelSize: 12,
              labelVisibility: (a: Record<string, unknown>, st: { isHovered: boolean; isHighlighted: boolean }) => (a.ctx ? "hidden" : a.sat === "agg" ? "visible" : a.sat === "dom" ? (props.current.mode === "network" && props.current.group ? "visible" : "hidden") : a.top || (!touch && st.isHovered) || st.isHighlighted ? "visible" : "hidden"),
              // DESIGN.md focus: the selected node gets a soft accent halo
              backdropVisibility: { whenState: "isHighlighted", then: "visible", else: "hidden" },
              backdropColor: alpha(css("--accent"), 0.18), backdropShadowColor: alpha(css("--accent"), 0.6), backdropShadowBlur: 14, backdropPadding: 4,
              cursor: "pointer",
            },
            edges: { size: { attribute: "size" }, color: { attribute: "color" }, dash: { attribute: "dash", defaultValue: 1 }, gap: { attribute: "gap", defaultValue: 0 } },
          },
          settings: {
            itemSizesReference: "positions", autoRescale: "once", zoomToSizeRatioFunction: (r: number) => r,
            renderEdgeLabels: false, hideEdgesOnMove: false, minEdgeThickness: 0.6, labelRenderedSizeThreshold: 0,
            minCameraRatio: 0.02, maxCameraRatio: 3, stagePadding: 24, enableEdgeEvents: true,
          },
        } as never);
      } catch {
        props.current.onLost(true);
        setFailed(true);
        return;
      }
      const { L, camera } = props.current;
      if (L) sigma.setCustomBBox(flipBox(L.box));
      if (camera?.cam) sigma.setCamera(camera.cam as ReturnType<Sigma["getCamera"]>);
      else if (camera) camera.cam = sigma.getCamera();
      S.current = { sigma, Graph: GraphCtor, level: "service", cache: new Map(), css, open: new Set(), anim: 0 };
      const ex = props.current.exporter;
      if (ex) ex.png = () => renderPng(S.current!.sigma, getComputedStyle(document.body).backgroundColor || "#ffffff");
      // the level a node belongs to: files opened in place at module level are files
      const lvOf = (id: string): Level => S.current!.sigma.getGraph().getNodeAttribute(id, "lvl") ?? S.current!.level;
      sigma.on("clickNode", ({ node }) => {
        const cur = S.current!;
        if (node.startsWith("agg:")) { const m = node.slice(4); if (cur.open.has(m)) cur.open.delete(m); else cur.open.add(m); setReady((r) => r + 1); return; }
        props.current.onSelect(isSat(node) ? null : { level: lvOf(node), id: node });
      });
      sigma.on("clickStage", () => props.current.onSelect(null));
      // hover cards, link clicks and the node menu (board 03); the canvas stays aria-hidden, the table is its twin
      const page = (e: { x: number; y: number }) => { const r = box.current!.getBoundingClientRect(); return { x: r.left + e.x, y: r.top + e.y }; };
      sigma.on("enterNode", ({ node, event }) => { if (!isSat(node)) props.current.onHover?.({ kind: "node", id: node, level: lvOf(node), ...page(event) }); });
      sigma.on("leaveNode", () => props.current.onHover?.(null));
      // a ghost (removed in the last 30 days) is no link of this date: nothing to inspect
      const ghost = (edge: string) => !!S.current!.sigma.getGraph().getEdgeAttribute(edge, "gone");
      sigma.on("enterEdge", ({ edge, event }) => { if (!ghost(edge)) props.current.onHover?.({ kind: "edge", id: edge, level: S.current!.level, ...page(event) }); });
      sigma.on("leaveEdge", () => props.current.onHover?.(null));
      sigma.on("clickEdge", ({ edge }) => { if (!ghost(edge)) props.current.onEdge?.(edge, (S.current!.sigma.getGraph().getEdgeAttribute(edge, "lvl") as Level | undefined) ?? S.current!.level); });
      sigma.on("rightClickNode", ({ node, event }) => { event.preventSigmaDefault?.(); event.original?.preventDefault?.(); if (!isSat(node)) props.current.onMenu?.(node, lvOf(node), page(event)); });
      sigma.on("doubleClickNode", ({ node, preventSigmaDefault }) => { preventSigmaDefault(); if (node.startsWith("ctx:")) props.current.onOpenGroup?.(node.slice(4)); });
      sigma.on("webglContextLost", () => props.current.onLost(true));
      sigma.on("webglContextRestored", () => { props.current.onLost(false); S.current?.cache.clear(); setReady((r) => r + 1); });
      const cam = sigma.getCamera();
      if (!camera || camera.cam === cam) cam.setState({ x: 0.5, y: 0.5, ratio: RATIO.service, angle: 0 });
      let moved = 0;
      cam.on("updated", (c) => {
        const cur = S.current;
        if (!cur) return;
        const want = levelFor(c.ratio);
        if (want !== cur.level) { cur.level = want; props.current.onLevel(want); setReady((r) => r + 1); }
        else if (want === "file") { cancelAnimationFrame(moved); moved = requestAnimationFrame(() => setReady((r) => r + 1)); }
      });
      setReady(1);
    })();
    return () => { dead = true; if (S.current) cancelAnimationFrame(S.current.anim); sigma?.kill(); S.current = null; };
  }, []);

  // theme or contrast changed: colours are read again
  useEffect(() => {
    const mo = new MutationObserver(() => { if (S.current) { S.current.css = tokens(); S.current.cache.clear(); setReady((r) => r + 1); } });
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "data-contrast", "data-hues"] });
    return () => mo.disconnect();
  }, []);

  // the drawn graph: this level's, from the cache when the data hasn't changed
  const { levels, L, hue, sel, trace, focus, mode, alt, dm, group, recentOn } = p;
  useEffect(() => {
    const cur = S.current;
    if (!cur || !ready || !levels || !L) return;
    const { sigma } = cur;
    sigma.setCustomBBox(flipBox(L.box));
    const level = cur.level;
    const lv = levels[level];
    let cull: ((x: number, y: number, r: number) => boolean) | null = null;
    // what a graph depends on besides its level: the modules opened in place, the grouping and the highlight
    let key = `${level}${level === "module" ? `|${[...cur.open].sort().join(",")}` : ""}|${group ? "g" : ""}${recentOn ? "r" : ""}`;
    if (level === "file" && lv.slice.nodes.id.length > MAX_FILES) {
      const { width, height } = sigma.getDimensions();
      const a = sigma.viewportToGraph({ x: 0, y: 0 }), b = sigma.viewportToGraph({ x: width, y: height });
      const [x0, x1, y0, y1] = [Math.min(a.x, b.x), Math.max(a.x, b.x), Math.min(a.y, b.y), Math.max(a.y, b.y)];
      cull = (x, y, r) => x + r >= x0 && x - r <= x1 && flipY(y) + r >= y0 && flipY(y) - r <= y1;
      // the services in view name the culled graph, so panning inside them reuses it; off the network plane a
      // coarse cell of the viewport does, since files sit where the layout puts them and not by service
      key += mode === "network"
        ? `:${[...L.services].filter(([, d]) => cull!(d.x, d.y, d.r)).map(([id]) => id).join(",")}`
        : `:${mode}:${[x0, x1, y0, y1].map((v) => Math.round(v / Math.max(1e-9, (x1 - x0) / 4))).join(",")}`;
    }
    type Tag = Graph & { _of?: unknown; _dm?: unknown; _mode?: GLMode; _alt?: unknown };
    const tagged = cur.cache.get(key) as Tag | undefined;
    let g = tagged && tagged._of === lv && tagged._dm === dm ? tagged : undefined;
    if (!g) {
      g = build(cur.Graph, lv, level, L, cur.css, hue, cull, { mode, alt, dm, group, recentOn, open: cur.open, files: levels.file });
      Object.assign(g, { _of: lv, _dm: dm, _mode: mode, _alt: alt });
      cur.cache.set(key, g);
      while (cur.cache.size > 3) cur.cache.delete(cur.cache.keys().next().value!);
    }
    if (sigma.getGraph() !== g) {
      sigma.setGraph(g);
      // FE-08's gate is timed from the data's arrival to the first drawn level (LiveMap marks the arrival)
      if (g.order && !performance.getEntriesByName("cartograph:map-drawn").length) sigma.once("afterRender", () => performance.mark("cartograph:map-drawn"));
    }
    // the layout changed: this graph moves to it, a visible one in a morph (none under reduced motion)
    const gm = g as Tag;
    if (gm._mode !== mode || gm._alt !== alt) {
      gm._mode = mode; gm._alt = alt;
      const T = targets(g, L, { alt });
      const from = new Map<string, { x: number; y: number; size: number }>();
      g.forEachNode((id, a) => from.set(id, { x: a.x, y: a.y, size: a.size }));
      cancelAnimationFrame(cur.anim);
      const put = (k: number) => {
        for (const [id, t] of T) {
          const f = from.get(id);
          if (!f || !g.hasNode(id)) continue;
          g.mergeNodeAttributes(id, { x: f.x + (t.x - f.x) * k, y: f.y + (t.y - f.y) * k, size: f.size + (t.size - f.size) * k });
        }
        sigma.refresh();
      };
      if (motionReduced() || g.order > MAX_ANIMATED || sigma.getGraph() !== g) put(1);
      else {
        const t0 = performance.now();
        const step = (now: number) => {
          const k = Math.min(1, (now - t0) / MORPH_MS);
          put(1 - Math.pow(1 - k, 3));
          if (k < 1) cur.anim = requestAnimationFrame(step);
        };
        cur.anim = requestAnimationFrame(step);
      }
    }
    // selection, and a trace's dimming
    const dim = (c: string) => alpha(c, 0.12);
    g.forEachNode((id, a) => {
      const on = sel !== null && id === sel.id && (a.lvl ?? level) === sel.level;
      if (sigma.getNodeState(id).isHighlighted !== on) sigma.setNodeState(id, { isHighlighted: on });
      if (a.sat) return;
      const lit = !trace || trace.has(id);
      g.mergeNodeAttributes(id, { color: lit ? a.c0 : dim(a.c0), zIndex: lit && trace ? 2 : 1 });
    });
    g.forEachEdge((e, a, src, dst) => {
      const lit = !trace || (trace.has(src) && trace.has(dst));
      g.setEdgeAttribute(e, "color", lit ? a.c0 : dim(a.c0));
    });
    sigma.refresh();
  }, [ready, levels, L, hue, sel, trace, mode, alt, dm, group, recentOn]);

  // fly to the selection
  useEffect(() => {
    const cur = S.current;
    if (!cur || !focus || !sel) return;
    const node = cur.sigma.getNodeDisplayData(sel.id);
    if (!L) return;
    const base = placeOf(L, sel.id, sel.level);
    const pl = posIn(L, p.alt, sel.id, sel.level, base, undefined);
    const at = node ? { x: node.x, y: node.y } : cur.sigma.graphToFramedGraph?.({ x: pl.x, y: flipY(pl.y) });
    if (at) void cur.sigma.getCamera().animate({ ...at, ratio: RATIO[sel.level] }, { duration: motionReduced() ? 0 : 400 });
    // focus is the trigger; sel and L are read as they are then
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus]);

  // a link's level: the camera goes to that level's resting zoom
  const fly = p.flyLevel;
  useEffect(() => {
    const cur = S.current;
    if (!cur || !ready || !fly?.n) return;
    void cur.sigma.getCamera().animate({ ratio: RATIO[fly.level] }, { duration: motionReduced() ? 0 : 300 });
    // fly.n is the trigger
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fly?.n, ready > 0]);

  return (
    <div className="lm-gl" aria-hidden>
      <div ref={box} className="lm-gl-stage" />
      {failed && <p className="lm-note">This browser can&apos;t draw the map in WebGL.</p>}
      <span className="lm-gl-zoom">{S.current ? `${Math.round(zoomOf(S.current.sigma.getCamera().ratio))}%` : ""}</span>
    </div>
  );
}
