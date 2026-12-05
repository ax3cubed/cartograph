"use client";

// FE-06: the map on the index, SVG path (workspaces up to I1's 2,000 drawn elements). The old Graph.tsx ported onto
// what the binary serves: Network, Adaptive and Ontology layouts with a morph between them, level of detail from zoom
// (services, modules, files), domain bundles and "+N" aggregates that open in place, hover cards, drag and pan,
// links that open the inspector, a node menu, and the focus view. Node names and paths are text nodes only.
import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type KeyboardEvent as ReactKey, type PointerEvent as ReactPointer } from "react";
import { forceCollide, forceLink, forceManyBody, forceSimulation, forceX, forceY, type Simulation, type SimulationNodeDatum } from "d3-force";
import { Maximize2, Minus, Plus } from "lucide-react";
import { motionReduced } from "@/lib/theme";
import type { GraphSlice } from "@/lib/api";
import { useRoving } from "../sidebar/useRoving";
import { isMenuKey, longPress, onMenuEvent, type MenuTarget } from "./NodeMenu";
import { tintCss, type DomainMap } from "./domains";
import { bundle, descendants, fanIn, kindsText, levelOf, lift, nodeStates, RANK, shortName, smallDepth, viewAt, WORKSPACE, type Depth, type MEdge, type MNode, type Model } from "./graphModel";
import { boxOf, seatOf, type Box, type Layout, type Pt } from "./graphLayout";
import type { DiffState } from "./levels";
import "./map.css";
import "./modeMap.css";

export type LayoutMode = "network" | "adaptive" | "ontology";
export const MODES: { id: LayoutMode; label: string }[] = [{ id: "network", label: "Network" }, { id: "adaptive", label: "Adaptive" }, { id: "ontology", label: "Ontology" }];

/** Pan and zoom shared by the two panes of a side-by-side compare. */
export interface SharedCam {
  get: () => Box | null;
  set: (c: Box) => void;
  sub: (f: () => void) => () => void;
}
export const sharedCam = (): SharedCam => {
  let cam: Box | null = null;
  const subs = new Set<() => void>();
  return { get: () => cam, set: (c) => { cam = c; subs.forEach((f) => f()); }, sub: (f) => { subs.add(f); return () => void subs.delete(f); } };
};

/** What the host calls to move the camera (the + and − keys, "fly to"). Filled in by the map. */
export interface MapControls { zoomBy?: (factor: number) => void; fit?: () => void; flyTo?: (id: string) => void; png?: () => Promise<Blob> }

export interface ModeMapProps {
  model: Model;
  slice: GraphSlice;
  /** Fixed layouts, from the workspace now. */
  layouts: { network: Layout; ontology: Layout };
  dm: DomainMap;
  mode: LayoutMode;
  detail: Depth | "auto";
  onDepth: (d: Depth) => void;
  /** The rail's scope: everything else dims. */
  scope: Set<string> | null;
  kind: string;
  weak: boolean;
  minUsed: number;
  diff?: { node: DiffState[]; link: DiffState[] };
  only?: "a" | "b" | null;
  /** Nodes lit by a trace or an answer; the rest dim. */
  highlight: Set<string> | null;
  focusId: string | null;
  selId: string | null;
  edgeSel: string | null;
  pinned: Set<string>;
  /** Group by domain: bundles at service level, hubs and domain names. Off draws every service link. */
  group?: boolean;
  /** The 30-day highlight: for each link of the slice, added in the 30 days up to the date. */
  recent?: boolean[];
  onSelect: (id: string) => void;
  onOpen: (id: string) => void;
  onEdge: (e: MEdge) => void;
  onMenu?: (t: MenuTarget, at: Pt | null, from: Element) => void;
  /** How many nodes the depth has and how many the filters leave. */
  onCounts?: (c: { total: number; shown: number; depth: Depth }) => void;
  camera?: SharedCam;
  ctl?: MapControls;
  /** Bumped to fly the camera to the selection. */
  fly?: number;
  label?: string;
}

type MenuOpen = (t: MenuTarget, at: Pt | null, from: Element) => void;
const menuProps = (t: MenuTarget, onMenu?: MenuOpen) => onMenu ? {
  onContextMenu: (e: React.MouseEvent) => { const el = e.currentTarget; onMenuEvent(e, (at) => onMenu(t, at, el)); },
  menuKey: (e: ReactKey) => { if (!isMenuKey(e)) return false; e.preventDefault(); e.stopPropagation(); onMenu(t, null, e.currentTarget); return true; },
  press: (e: ReactPointer) => { const el = e.currentTarget; longPress(e, (at) => onMenu(t, at, el)); },
} : { onContextMenu: undefined, menuKey: () => false, press: () => {} };

/** A five-point star centred on (cx, cy), for the pinned marker. */
const star = (cx: number, cy: number, R: number) =>
  Array.from({ length: 10 }, (_, i) => {
    const r = i % 2 ? R * 0.45 : R, a = (i * Math.PI) / 5 - Math.PI / 2;
    return `${i ? "L" : "M"}${(cx + r * Math.cos(a)).toFixed(1)},${(cy + r * Math.sin(a)).toFixed(1)}`;
  }).join("") + "Z";
const hubLabel = (name: string) => {
  const [head, ...rest] = name.split("-");
  return rest.length ? [`${head}-`, rest.join("-")] : [name];
};
const hash = (s: string) => Math.abs([...s].reduce((h, c) => (h * 31 + c.charCodeAt(0)) | 0, 7));
const curve = (a: Pt, b: Pt, bend: number) => {
  const cx = ((a.x + b.x) / 2) * bend, cy = ((a.y + b.y) / 2) * bend;
  return `M${a.x.toFixed(1)},${a.y.toFixed(1)} Q${cx.toFixed(1)},${cy.toFixed(1)} ${b.x.toFixed(1)},${b.y.toFixed(1)}`;
};
/** Board 00: services below 60% zoom, modules to 140%, files above. Fit is drawn at 50%. */
export const zoomPct = (base: Box, cam: Box) => (50 * base.w) / cam.w;
export const depthFor = (pct: number): Depth => (pct < 60 ? 1 : pct <= 140 ? 2 : 3);
export const DEPTH_WORD = ["", "services", "modules", "files"] as const;
const nameOfKind = (k: string) => (k === "service" ? "Service" : k === "module" ? "Module" : k === "file" ? "File" : "Workspace");

// ---------- camera: viewBox pan and zoom (stays crisp), wheel, drag, pinch ----------

function useCamera(base: Box, shared?: SharedCam) {
  const svg = useRef<SVGSVGElement>(null);
  const [own, setOwn] = useState<Box>(base);
  const subscribed = useSyncExternalStore(shared?.sub ?? (() => () => {}), () => shared?.get() ?? null, () => null);
  const cam = shared ? subscribed ?? base : own;
  const camRef = useRef(cam);
  camRef.current = cam;
  const setCam = (c: Box | ((p: Box) => Box)) => {
    const next = typeof c === "function" ? c(camRef.current) : c;
    camRef.current = next;
    if (shared) shared.set(next); else setOwn(next);
  };
  const baseKey = `${base.x}|${base.y}|${base.w}|${base.h}`;
  const baseRef = useRef(base);
  baseRef.current = base;
  const raf = useRef(0);
  const moved = useRef(false);
  useEffect(() => { cancelAnimationFrame(raf.current); setCam(baseRef.current); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [baseKey]);

  const clampW = (w: number) => Math.min(base.w * 2.6, Math.max(base.w / 12, w));
  const animateTo = (to: Box) => {
    cancelAnimationFrame(raf.current);
    if (motionReduced()) return setCam(to);
    const from = camRef.current, t0 = performance.now();
    const step = (now: number) => {
      const k = Math.min(1, (now - t0) / 420), e = 1 - Math.pow(1 - k, 4);
      setCam({ x: from.x + (to.x - from.x) * e, y: from.y + (to.y - from.y) * e, w: from.w + (to.w - from.w) * e, h: from.h + (to.h - from.h) * e });
      if (k < 1) raf.current = requestAnimationFrame(step);
    };
    raf.current = requestAnimationFrame(step);
  };
  const toSvg = (cx: number, cy: number): Pt => {
    const m = svg.current?.getScreenCTM();
    return m ? new DOMPoint(cx, cy).matrixTransform(m.inverse()) : { x: 0, y: 0 };
  };
  const scale = () => svg.current?.getScreenCTM()?.a || 1;
  const zoomAt = (factor: number, p: Pt, animate = false) => {
    const c = camRef.current;
    const w = clampW(c.w / factor), f = w / c.w;
    const next = { x: p.x - (p.x - c.x) * f, y: p.y - (p.y - c.y) * f, w, h: c.h * f };
    if (animate) animateTo(next); else (cancelAnimationFrame(raf.current), setCam(next));
  };
  const centre = (): Pt => ({ x: camRef.current.x + camRef.current.w / 2, y: camRef.current.y + camRef.current.h / 2 });
  const fitTo = (pts: Pt[], pad = 90) => {
    const b = baseRef.current;
    if (!pts.length) return animateTo(b);
    const xs = pts.map((p) => p.x), ys = pts.map((p) => p.y);
    const minX = Math.min(...xs) - pad, maxX = Math.max(...xs) + pad, minY = Math.min(...ys) - pad, maxY = Math.max(...ys) + pad;
    const ratio = b.w / b.h;
    const w = clampW(Math.min(Math.max(maxX - minX, (maxY - minY) * ratio, b.w / 3), b.w * 1.2));
    animateTo({ x: (minX + maxX) / 2 - w / 2, y: (minY + maxY) / 2 - (w / ratio) / 2, w, h: w / ratio });
  };

  useEffect(() => {
    const el = svg.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      // pinch (ctrl+wheel) and mouse wheels zoom; two-finger trackpad scroll pans
      const mouseWheel = e.deltaMode === 1 || (Math.abs(e.deltaY) >= 40 && e.deltaX === 0 && Number.isInteger(e.deltaY));
      if (e.ctrlKey || mouseWheel) zoomAt(Math.exp(-e.deltaY * (e.ctrlKey ? 0.012 : 0.0018)), toSvg(e.clientX, e.clientY));
      else {
        const s = scale();
        cancelAnimationFrame(raf.current);
        setCam((c) => ({ ...c, x: c.x + e.deltaX / s, y: c.y + e.deltaY / s }));
      }
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  });

  // background drag = pan, two pointers = pinch
  const pointers = useRef(new Map<number, Pt>());
  const onPointerDown = (e: ReactPointer) => {
    if (e.button !== 0) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.current.size > 1) return;
    moved.current = false;
    cancelAnimationFrame(raf.current);
    let pinch = 0;
    const move = (ev: PointerEvent) => {
      const prev = pointers.current.get(ev.pointerId);
      if (!prev) return;
      pointers.current.set(ev.pointerId, { x: ev.clientX, y: ev.clientY });
      if (pointers.current.size >= 2) {
        const [a, b] = [...pointers.current.values()];
        const d = Math.hypot(a.x - b.x, a.y - b.y);
        if (pinch) zoomAt(d / pinch, toSvg((a.x + b.x) / 2, (a.y + b.y) / 2));
        pinch = d;
        moved.current = true;
        return;
      }
      if (!moved.current && Math.abs(ev.clientX - e.clientX) + Math.abs(ev.clientY - e.clientY) < 4) return;
      moved.current = true;
      const s = scale();
      setCam((c) => ({ ...c, x: c.x - (ev.clientX - prev.x) / s, y: c.y - (ev.clientY - prev.y) / s }));
    };
    const up = (ev: PointerEvent) => {
      pointers.current.delete(ev.pointerId);
      pinch = 0;
      if (pointers.current.size) return;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  };
  useEffect(() => () => cancelAnimationFrame(raf.current), []);
  return { svg, cam, base, moved, toSvg, onPointerDown, fitTo, home: () => animateTo(baseRef.current), zoomBy: (f: number) => zoomAt(f, centre(), true) };
}
type Camera = ReturnType<typeof useCamera>;

/** The width and height of an element, kept current. */
function useSize(ref: React.RefObject<Element | null>) {
  const [s, set] = useState({ w: 0, h: 0 });
  // before paint: a first frame on the fallback scale drew every ku-sized target too small
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => {
      const { width: w, height: h } = el.getBoundingClientRect();
      set((p) => (p.w === w && p.h === h ? p : { w, h }));
    };
    read();
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return s;
}

function ZoomControls({ camera, info }: { camera: Camera; info: string }) {
  return (
    <div className="zoom mm-zoom">
      <span className="mm-zoom-info" aria-live="polite">{info}</span>
      <button type="button" className="round-btn" onClick={() => camera.zoomBy(1 / 1.35)} aria-label="Zoom out"><Minus size={16} /></button>
      <button type="button" className="round-btn" onClick={() => camera.zoomBy(1.35)} aria-label="Zoom in"><Plus size={16} /></button>
      <button type="button" className="round-btn" onClick={camera.home} aria-label="Fit map"><Maximize2 size={15} /></button>
    </div>
  );
}

/** Map items are one tab stop; arrows move between nodes first, then links. */
const ROVE = [".node, .leaf", ".map-aggbtn", ".link-hit"];
type Card = { x: number; y: number; node?: string; edge?: MEdge };

export default function ModeMap(p: ModeMapProps) {
  return p.focusId && p.model.byId.has(p.focusId) ? <FocusMap key={p.focusId} {...p} focusId={p.focusId} /> : <NetworkMap {...p} />;
}

// ---------- network, adaptive and ontology ----------

type SimNode = SimulationNodeDatum & { id: string };
const MORPH_MS = 420;
const MAX_ANIMATED = 900; // past this many nodes a change snaps; a frame of the tween must stay cheap

function NetworkMap(p: ModeMapProps) {
  const { model: m, slice: s, layouts, dm, mode } = p;
  const wrap = useRef<HTMLDivElement>(null);
  const size = useSize(wrap);
  const ratio = size.w && size.h ? size.w / size.h : 1000 / 880;
  const fixed = mode === "ontology" ? layouts.ontology : layouts.network;
  // the first fit holds every service, module and file of the workspace now, in the layout being shown
  const base = useMemo(() => boxOf([...fixed.pos.values()], 90, ratio), [fixed, ratio]);
  const camera = useCamera(base, p.camera);
  const svgBox = useSize(camera.svg);
  const rove = useRoving(camera.svg, ROVE);
  const [hover, setHover] = useState<string | null>(null);
  const [card, setCard] = useState<Card | null>(null);
  const [open, setOpen] = useState<Set<string>>(new Set()); // modules whose files are shown in place
  const [said, setSaid] = useState("");
  const pct = zoomPct(camera.base, camera.cam);
  // a small workspace shows its services and their modules at fit, and one with no modules its files (board 03)
  const floor = useMemo(() => smallDepth(m), [m]);
  const autoDepth = Math.max(depthFor(pct), floor) as Depth;
  const depth: Depth = p.detail === "auto" ? autoDepth : p.detail;
  useEffect(() => { p.onDepth(autoDepth); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [autoDepth]);

  const view = useMemo(() => viewAt(m, s, { depth, open, kind: p.kind, weak: p.weak, minUsed: p.minUsed, diff: p.diff, only: p.only, root: mode === "ontology" }), [m, s, depth, open, p.kind, p.weak, p.minUsed, p.diff, p.only, mode]);
  useEffect(() => { p.onCounts?.({ total: view.total, shown: view.shownCount, depth }); /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [view.total, view.shownCount, depth]);
  // domain bundles at service level; the board splits them into service links past 60% zoom
  const grouped = p.group !== false;
  const edges = useMemo(() => (depth === 1 && grouped ? bundle(view.edges, dm) : view.edges), [view.edges, depth, dm, grouped]);
  const shownIds = useMemo(() => new Set(view.nodes), [view.nodes]);
  const fan = useMemo(() => fanIn(view.edges), [view.edges]);
  const states = useMemo(() => (p.diff ? nodeStates(m, p.diff.node) : null), [m, p.diff]);

  // ----- where each node is drawn: the fixed layout, a tween between layouts, or the force simulation -----
  const target = useMemo(() => {
    const out = new Map<string, Pt>();
    for (const id of view.nodes) out.set(id, seatOf(fixed, m.byId.get(id)!));
    return out;
  }, [view.nodes, fixed, m]);
  const cur = useRef(new Map<string, Pt>());
  const [, redraw] = useState(0);
  const raf = useRef(0);
  const sim = useRef<Simulation<SimNode, undefined> | null>(null);
  const simNodes = useRef(new Map<string, SimNode>());
  const live = mode === "adaptive";
  /** A node's drawn place now, else its nearest placed ancestor's: a new node grows out of its parent. */
  const seed = (id: string): Pt | undefined => {
    for (let n = m.byId.get(id); n; n = n.parent ? m.byId.get(n.parent) : undefined) { const c = cur.current.get(n.id); if (c) return c; }
    return undefined;
  };
  useEffect(() => {
    if (live) return;
    sim.current?.stop();
    const from = new Map<string, Pt>();
    for (const [id, to] of target) from.set(id, cur.current.get(id) ?? seed(id) ?? to);
    const apply = (k: number) => {
      const next = new Map<string, Pt>();
      for (const [id, to] of target) { const f = from.get(id)!; next.set(id, { x: f.x + (to.x - f.x) * k, y: f.y + (to.y - f.y) * k }); }
      cur.current = next;
      redraw((v) => v + 1);
    };
    if (motionReduced() || target.size > MAX_ANIMATED) { apply(1); return; }
    const t0 = performance.now();
    const step = (now: number) => {
      const k = Math.min(1, (now - t0) / MORPH_MS), e = 1 - Math.pow(1 - k, 3);
      apply(e);
      if (k < 1) raf.current = requestAnimationFrame(step);
    };
    raf.current = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf.current);
    // `seed` reads refs only
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target, live]);

  const nodeKey = view.nodes.join("|");
  const edgeKey = edges.map((e) => e.key).join("|");
  useEffect(() => {
    if (!live) { simNodes.current.clear(); return; }
    cancelAnimationFrame(raf.current);
    const anchor = (id: string): Pt => { const n = m.byId.get(id)!; return layouts.network.pos.get(n.service || id) ?? { x: 0, y: 0 }; };
    const known = simNodes.current.size > 0;
    const nodes = view.nodes.map((id): SimNode => {
      const prev = simNodes.current.get(id);
      if (prev) return prev;
      const from = seed(id) ?? target.get(id) ?? { x: 0, y: 0 };
      const h = hash(id);
      return { id, x: from.x + (h % 17) - 8, y: from.y + ((h >> 5) % 17) - 8 };
    });
    simNodes.current = new Map(nodes.map((n) => [n.id, n]));
    type L = { source: string; target: string; dist: number; s: number };
    const tree: L[] = view.nodes.filter((id) => { const n = m.byId.get(id)!; return n.parent && shownIds.has(n.parent); })
      .map((id) => { const n = m.byId.get(id)!; return { source: id, target: n.parent!, dist: n.kind === "file" ? 30 : n.kind === "module" ? 90 : 200, s: 0.7 }; });
    const deps: L[] = edges.map((e) => ({ source: e.from, target: e.to, dist: 180, s: 0.05 + Math.min(e.count, 5) * 0.02 }));
    const kindOf = (d: SimNode) => m.byId.get(d.id)!.kind;
    const rad = (d: SimNode) => (kindOf(d) === "service" ? 26 : kindOf(d) === "module" ? 13 : kindOf(d) === "workspace" ? 30 : 6);
    const sm = forceSimulation(nodes)
      .force("charge", forceManyBody<SimNode>().strength((d) => (kindOf(d) === "service" ? -500 : kindOf(d) === "module" ? -160 : -60)))
      .force("link", forceLink<SimNode, L & SimulationNodeDatum>([...tree, ...deps] as never).id((d) => d.id).distance((l) => (l as unknown as L).dist).strength((l) => (l as unknown as L).s))
      .force("collide", forceCollide<SimNode>((d) => rad(d) + (kindOf(d) === "file" ? 6 : 18)))
      .force("x", forceX<SimNode>((d) => anchor(d.id).x).strength(0.05))
      .force("y", forceY<SimNode>((d) => anchor(d.id).y).strength(0.05))
      .alpha(known ? 0.6 : 1)
      .on("tick", () => {
        cur.current = new Map(nodes.map((n) => [n.id, { x: n.x!, y: n.y! }]));
        redraw((v) => v + 1);
      });
    if (motionReduced()) { sm.stop(); for (let i = 0; i < 160; i++) sm.tick(); cur.current = new Map(nodes.map((n) => [n.id, { x: n.x!, y: n.y! }])); redraw((v) => v + 1); }
    sim.current = sm;
    return () => void sm.stop();
    // seed and target read what is current
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [live, nodeKey, edgeKey]);

  const pos = (id: string): Pt => cur.current.get(id) ?? target.get(id) ?? { x: 0, y: 0 };

  // drag a node in adaptive mode; in the fixed layouts a drag pans the map
  const dragNode = (e: ReactPointer, id: string) => {
    if (!live || e.button !== 0) return;
    e.stopPropagation();
    const n = simNodes.current.get(id);
    if (!n) return;
    camera.moved.current = false;
    const start = { x: e.clientX, y: e.clientY };
    const move = (ev: PointerEvent) => {
      if (!camera.moved.current && Math.abs(ev.clientX - start.x) + Math.abs(ev.clientY - start.y) < 4) return;
      camera.moved.current = true;
      const at = camera.toSvg(ev.clientX, ev.clientY);
      n.fx = at.x; n.fy = at.y;
      sim.current?.alphaTarget(0.25).restart();
    };
    const up = () => {
      n.fx = n.fy = null;
      sim.current?.alphaTarget(0);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  // the host's controls: zoom keys, fly to the selection, a PNG of what is drawn
  const camRef = useRef(camera);
  camRef.current = camera;
  useEffect(() => {
    if (!p.ctl) return;
    p.ctl.zoomBy = (f) => camRef.current.zoomBy(f);
    p.ctl.fit = () => camRef.current.home();
    p.ctl.flyTo = (id) => { const at = cur.current.get(id) ?? target.get(id); if (at) camRef.current.fitTo([at], 140); };
    // ctl is the host's object
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target]);
  useEffect(() => { if (p.fly && p.selId) { const at = cur.current.get(p.selId) ?? target.get(p.selId); if (at) camera.fitTo([at], 140); } /* eslint-disable-next-line react-hooks/exhaustive-deps */ }, [p.fly]);
  // fly to the evidence when an answer or a trace arrives
  const hlKey = p.highlight ? [...p.highlight].join("|") : "";
  useEffect(() => {
    if (!p.highlight?.size) return;
    const t = setTimeout(() => camera.fitTo([...p.highlight!].map((id) => { const n = m.byId.get(id); return n ? lift(m, n, depth, open) : id; }).map((id) => cur.current.get(id) ?? target.get(id)).filter((x): x is Pt => !!x)), 60);
    return () => clearTimeout(t);
    // the highlight's contents are the trigger
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hlKey]);

  // emphasis: compare beats hover beats an answer or trace beats the rail's scope
  const scope = p.scope;
  const hl = useMemo(() => (p.highlight ? new Set([...p.highlight].map((id) => { const n = m.byId.get(id); return n && n.kind === "file" ? lift(m, n, depth, open) : id; })) : null), [p.highlight, m, depth, open]);
  const hoverSet = useMemo(() => {
    if (!hover) return null;
    const out = new Set([hover]);
    for (const e of edges) if (e.from === hover || e.to === hover) out.add(e.from).add(e.to);
    return out;
  }, [hover, edges]);
  const touched = useMemo(() => {
    if (!p.diff) return null;
    const out = new Set<string>();
    for (const e of edges) if (e.diff && e.diff !== "unchanged") out.add(e.from).add(e.to);
    for (const id of view.nodes) if (states?.get(id) === "added" || states?.get(id) === "removed") out.add(id);
    return out;
  }, [p.diff, edges, view.nodes, states]);
  const lit = (id: string) => (touched ? touched.has(id) : hoverSet ? hoverSet.has(id) : hl ? hl.has(id) : scope ? scope.has(id) : true);

  // sizes: dots keep near their screen size as the map zooms; text keeps it exactly
  // world units per screen px, from the <svg>'s own box: the viewBox is fitted (meet) into that, and in
  // Firefox the <svg> can be smaller than its wrapper, which made every ku-sized target too small
  const ku = svgBox.w && svgBox.h ? Math.max(camera.cam.w / svgBox.w, camera.cam.h / svgBox.h) : camera.cam.w / (size.w || 1000);
  const kr = ku * Math.pow(Math.max(0.25, camera.base.w / camera.cam.w), 0.35);
  const maxFan = Math.max(1, ...view.nodes.map((id) => fan.get(id) ?? 0));
  const radius = (n: MNode) => (n.kind === "workspace" ? 30 : n.kind === "service" ? 12 + 13 * Math.sqrt((fan.get(n.id) ?? 0) / maxFan) : n.kind === "module" ? 8 + Math.min(5, Math.log2(n.files + 1)) : 4 + Math.min(fan.get(n.id) ?? 0, 7) * 1.1) * kr;
  const atDepth = view.nodes.map((id) => m.byId.get(id)!).filter((n) => RANK[n.kind] === depth);
  const topFan = useMemo(() => new Set([...atDepth].sort((a, b) => (fan.get(b.id) ?? 0) - (fan.get(a.id) ?? 0) || (a.id < b.id ? -1 : 1)).slice(0, 12).map((n) => n.id)), [atDepth, fan]);
  const everyFile = mode === "ontology" && atDepth.length <= 60;
  const labelled = atDepth.filter((n) => depth !== 1 || topFan.has(n.id)).length;
  const info = `${Math.round(pct)}% · ${DEPTH_WORD[depth]} · ${labelled} of ${atDepth.length} labelled`;

  const linkW = (e: MEdge) => Math.min(10, (e.cross ? 2.25 : 1.25) * Math.sqrt(Math.max(e.count, 1)));
  const bend = mode === "ontology" ? 0.25 : 1;
  const nameOf = (id: string) => { const n = m.byId.get(id); return n ? shortName(n) : id; };
  const toggle = (id: string) => setOpen((o) => { const x = new Set(o); if (x.has(id)) x.delete(id); else x.add(id); return x; });
  const place = (e: { clientX: number; clientY: number }, extra: Partial<Card>) => {
    const r = wrap.current?.getBoundingClientRect();
    if (r) setCard({ x: e.clientX - r.left, y: e.clientY - r.top, ...extra });
  };
  const tree = view.nodes.filter((id) => { const n = m.byId.get(id)!; return n.parent && shownIds.has(n.parent) && !(depth === 1 && n.kind === "service"); });
  // a domain's hub reaches its services (board 00), drawn thin at service level in the network layout
  const spokes = depth === 1 && mode === "network" && grouped ? dm.domains.flatMap((d) => d.services.filter((sv) => shownIds.has(sv) && sv !== dm.hub(d.id)).map((sv) => [dm.hub(d.id)!, sv] as const)).filter(([h]) => shownIds.has(h)) : [];

  return (
    <div className="mm" ref={wrap} onPointerLeave={() => { setCard(null); setHover(null); }}>
      <ZoomControls camera={camera} info={info} />
      <svg
        onKeyDown={(e) => {
          if (rove.onKey(e)) {
            const el = document.activeElement as HTMLElement | null;
            const id = el?.dataset.id;
            const n = id ? m.byId.get(id) : null;
            if (n) setSaid(`${nameOfKind(n.kind).toLowerCase()} ${shortName(n)}, ${fan.get(n.id) ?? 0} incoming`);
          }
        }}
        onFocus={rove.onFocus}
        ref={camera.svg}
        className={`graph lm-svg mm-graph${live ? " is-live" : ""}`}
        data-mode={mode}
        data-depth={depth}
        style={{ ["--k" as string]: ku } as CSSProperties}
        viewBox={`${camera.cam.x} ${camera.cam.y} ${camera.cam.w} ${camera.cam.h}`}
        onPointerDown={camera.onPointerDown}
        role="group"
        aria-label={`${p.label ?? ""}${MODES.find((x) => x.id === mode)!.label} map, ${DEPTH_WORD[depth]} visible, ${view.shownCount} of ${view.total} ${DEPTH_WORD[depth]}. Drag to pan, scroll or pinch to zoom.`}
      >
        {/* drawn once the box is measured: Firefox kept the first frame's target sizes in getBoundingClientRect */}
        {svgBox.w > 0 && <>
        {[180, 290, 400].map((r) => <ellipse key={r} className="orbit" rx={r * 1.3 * Math.max(1, camera.base.w / 1000)} ry={r * Math.max(1, camera.base.w / 1000)} />)}

        {mode === "network" && grouped && depth <= 2 && [...fixed.domains].filter(([id]) => dm.domains.length > 1 || id !== WORKSPACE).map(([id, d]) => {
          const dom = dm.domains.find((x) => x.id === id);
          return dom && dom.services.some((sv) => shownIds.has(sv)) ? (
            <text key={id} className="map-dom" x={d.x} y={d.y - d.r - 8 * ku * 2} textAnchor="middle" style={{ ["--c" as string]: tintCss(dom.tint), fontSize: 12 * ku } as CSSProperties}>{id}</text>
          ) : null;
        })}

        <g className="tree-edges">
          {tree.map((id) => {
            const n = m.byId.get(id)!;
            return <path key={id} d={curve(pos(n.parent!), pos(id), mode === "ontology" ? 1.25 : 1)} className={lit(id) ? "" : "is-dim"} />;
          })}
          {spokes.map(([h, sv]) => <path key={`${h}>${sv}`} d={curve(pos(h), pos(sv), 1)} className={lit(sv) ? "" : "is-dim"} />)}
        </g>

        <g className="links">
          {edges.map((e) => {
            const pa = pos(e.from), pb = pos(e.to);
            const d = curve(pa, pb, bend);
            const hot = hover && (e.from === hover || e.to === hover);
            const sel = p.edgeSel === e.key;
            const dim = !hot && !sel && (e.diff ? e.diff === "unchanged" : !(lit(e.from) && lit(e.to)));
            const lvl = levelOf(e.best);
            const cls = ["link", lvl !== "exact" ? `c-${lvl}` : "", e.cross ? "is-cross" : "", e.bundle ? "is-bundle" : "", e.diff && e.diff !== "unchanged" ? `cmp-${e.diff}` : "", hot ? "is-hot" : "", sel ? "is-sel" : "", dim ? "is-dim" : "", mode === "ontology" && !hot && !e.diff ? "is-faint" : "", !e.diff && p.recent && e.ids.some((j) => p.recent![j]) ? "is-recent" : ""].join(" ");
            const w = linkW(e);
            const mx = (pa.x + pb.x) / 4 + ((pa.x + pb.x) / 2) * bend / 2, my = (pa.y + pb.y) / 4 + ((pa.y + pb.y) / 2) * bend / 2;
            const title = e.bundle ? `${e.bundle.fromDomain} → ${e.bundle.toDomain}` : `${nameOf(e.from)} → ${nameOf(e.to)}`;
            const label = `${title}: ${e.count} link${e.count === 1 ? "" : "s"} (${kindsText(e.kinds)})${lvl !== "exact" ? `, ${lvl} at best` : ""}${e.fixed ? ", overridden" : ""}`;
            const pick = () => !camera.moved.current && p.onEdge(e);
            const mp = menuProps({ type: "link", a: e.from, b: e.to }, p.onMenu);
            return (
              <g key={e.key} className="link-g" data-edge={e.key}>
                <g className="link-hit link-hit-g" tabIndex={-1} role="button" aria-label={`Inspect ${label}`} aria-haspopup="menu"
                  onContextMenu={mp.onContextMenu} onPointerDown={mp.press}
                  onClick={pick} onKeyDown={(ev) => mp.menuKey(ev) || ((ev.key === "Enter" || ev.key === " ") && (ev.preventDefault(), pick()))}
                  onPointerEnter={(ev) => { setHover(e.from); place(ev, { edge: e }); }} onPointerMove={(ev) => place(ev, { edge: e })} onPointerLeave={() => { setHover(null); setCard(null); }}
                  onFocus={() => setSaid(label)}>
                  <path className="link-hit-path" d={d} />
                  {/* a 32 px target at the line's middle: a line alone is too thin to press (WCAG 2.5.8) */}
                  <circle className="link-hit-dot" cx={mx} cy={my} r={16 * ku} />
                </g>
                <path d={d} className={cls} style={{ strokeWidth: `calc(${w}px * var(--link-w))`, ["--so" as string]: 0.2 + 0.3 * e.best } as CSSProperties}>
                  <title>{label}</title>
                </path>
                {e.fixed && <rect className="map-dia" x={mx - 5} y={my - 5} width="10" height="10" rx="1.5" transform={`rotate(45 ${mx} ${my})`} />}
              </g>
            );
          })}
        </g>

        {view.nodes.map((id) => {
          const n = m.byId.get(id)!;
          const { x, y } = pos(id);
          const r = radius(n);
          const hub = n.kind === "service" || n.kind === "workspace";
          const isSel = p.selId === id;
          const showLabel = n.kind === "workspace" || (n.kind === "service" && (depth > 1 || topFan.has(id))) || n.kind === "module" || hover === id || (hoverSet?.has(id) ?? false) || isSel
            || (n.kind === "file" && (everyFile || topFan.has(id) || (hl?.has(id) ?? false)));
          const right = mode === "ontology" ? x >= 0 : true;
          const agg = n.kind === "module" && depth === 2 ? n.files : 0;
          const isOpen = open.has(id);
          const st = states?.get(id);
          const isPinned = p.pinned.has(id) && n.kind !== "workspace";
          const mp = menuProps({ type: "node", id }, p.onMenu);
          const tint = n.service ? tintCss(dm.tintOf(n.service)) : "var(--steel)";
          const label = `${n.kind} ${shortName(n)}${isPinned ? ", pinned" : ""}${agg ? `, ${agg} files inside` : ""}`;
          return (
            <Fragment key={id}>
            <g
              data-id={id}
              data-kind={n.kind}
              className={`node k-${n.kind} ${lit(id) ? "" : "is-dim"} ${hover === id ? "is-hover" : ""} ${isSel ? "is-sel" : ""} ${st === "added" ? "is-added" : st === "removed" ? "is-removed" : ""} ${live ? "is-draggable" : ""}`}
              style={{ transform: `translate(${x}px, ${y}px)`, ["--c" as string]: n.kind === "workspace" ? "var(--accent)" : tint } as CSSProperties}
              tabIndex={-1}
              role="button"
              aria-label={label}
              aria-pressed={isSel}
              aria-haspopup="menu"
              onPointerDown={(e) => { mp.press(e); dragNode(e, id); }}
              onContextMenu={mp.onContextMenu}
              onClick={() => !camera.moved.current && p.onSelect(id)}
              onDoubleClick={() => p.onOpen(id)}
              onKeyDown={(e) => mp.menuKey(e) || (e.key === "Enter" ? (e.preventDefault(), p.onOpen(id)) : e.key === " " && (e.preventDefault(), p.onSelect(id)))}
              onPointerEnter={(e) => { setHover(id); place(e, { node: id }); }}
              onPointerMove={(e) => place(e, { node: id })}
              onPointerLeave={() => { setHover(null); setCard(null); }}
              onFocus={() => { setHover(id); setSaid(label); }}
              onBlur={() => setHover(null)}
            >
              <circle className="hit" r={n.kind === "file" ? r + ku : Math.max(r + 6 * ku, 12 * ku)} />
              <circle className={n.kind === "file" ? "ring" : "dot"} r={r} />
              {isPinned && <>
                <circle className="map-pin-ring" r={r + 3.5 * ku} />
                <path className="map-pin-star" d={star((r + 2 * ku) * 0.71, -(r + 2 * ku) * 0.71, 7 * ku)} />
              </>}
              {showLabel && (
                hub && mode !== "ontology" ? (
                  <text className="lbl lbl-hub" y={r + 16 * ku} textAnchor="middle">
                    {hubLabel(shortName(n)).map((t, i) => <tspan key={i} x="0" dy={i ? 13 * ku : 0}>{t}</tspan>)}
                  </text>
                ) : n.kind === "file" && mode === "ontology" ? (
                  <text className="lbl lbl-file" x={right ? r + 6 * ku : -r - 6 * ku} y={3.5 * ku} textAnchor={right ? "start" : "end"}>{shortName(n)}</text>
                ) : (
                  <text className={`lbl ${hub ? "lbl-hub" : n.kind === "module" ? "lbl-mod" : "lbl-file"}`} y={r + (agg && !isOpen ? 26 : 12) * ku} textAnchor="middle">{shortName(n)}</text>
                )
              )}
            </g>
            {agg > 0 && (
              <g className={`node-agg ${lit(id) ? "" : "is-dim"}`} style={{ transform: `translate(${x}px, ${y}px)` }}>
                <g className="map-aggbtn" role="button" tabIndex={-1} aria-pressed={isOpen} aria-label={isOpen ? `Hide ${agg} files in ${shortName(n)}` : `+${agg} files in ${shortName(n)}, show them`}
                  onPointerDown={(e) => e.stopPropagation()} onClick={(e) => (e.stopPropagation(), toggle(id))}
                  onKeyDown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), e.stopPropagation(), toggle(id))}>
                  {/* S07: at least a 32 px target at any zoom */}
                  <circle className="map-agg-hit" r={Math.max(r + 7 * ku, 16.5 * ku)} />
                  <circle className="map-agg" r={r + 7 * ku} />
                  {!isOpen && <text className="map-agg-n" y={r + 7 * ku + 12 * ku} textAnchor="middle" style={{ fontSize: 10.5 * ku } as CSSProperties}>{`+${agg}`}</text>}
                </g>
              </g>
            )}
            </Fragment>
          );
        })}
        </>}
      </svg>
      {card && <HoverCard card={card} model={m} dm={dm} edges={view.edges} fan={fan} nameOf={nameOf} bounds={size} />}
      <p className="sh-sr" aria-live="polite">{said}</p>
    </div>
  );
}

/** Beyond labels: what a node or a line is, and what a click does (board 03's hover card). */
function HoverCard({ card, model: m, dm, edges, fan, nameOf, bounds }: { card: Card; model: Model; dm: DomainMap; edges: MEdge[]; fan: Map<string, number>; nameOf: (id: string) => string; bounds: { w: number; h: number } }) {
  const flip = card.x > bounds.w - 240;
  const style: CSSProperties = { left: flip ? card.x - 214 : card.x + 14, top: Math.max(8, Math.min(card.y + 14, bounds.h - 110)) };
  if (card.edge) {
    const e = card.edge;
    const lvl = levelOf(e.best);
    return (
      <div className="mm-card" style={style} role="tooltip">
        <b>{e.bundle ? `${e.bundle.fromDomain} → ${e.bundle.toDomain}` : `${nameOf(e.from)} → ${nameOf(e.to)}`}</b>
        <span>{e.count} link{e.count === 1 ? "" : "s"} · {kindsText(e.kinds)}</span>
        {(lvl !== "exact" || e.fixed) && <span>{[lvl !== "exact" ? `${lvl} at best` : "", e.fixed ? "overridden" : ""].filter(Boolean).join(" · ")}</span>}
        <i>Click to list {e.count === 1 ? "it" : "them"}</i>
      </div>
    );
  }
  const n = m.byId.get(card.node ?? "");
  if (!n) return null;
  const used = fan.get(n.id) ?? 0, uses = edges.filter((e) => e.from === n.id).reduce((a, e) => a + e.count, 0);
  const domain = n.service ? dm.domainOf(n.service)?.id : undefined;
  return (
    <div className="mm-card" style={style} role="tooltip">
      <b>{shortName(n)}</b>
      <span>{nameOfKind(n.kind)}{domain && n.kind !== "workspace" ? ` · ${domain}` : ""}</span>
      {n.kind !== "file" && <span>{n.files} file{n.files === 1 ? "" : "s"}</span>}
      <span>Used by {used} · uses {uses}</span>
      <i>Click to select, double-click to focus</i>
    </div>
  );
}

// ---------- focus (ego) view ----------

const FOCUS_BASE: Box = { x: -560, y: -330, w: 1120, h: 660 };

function FocusMap(p: ModeMapProps & { focusId: string }) {
  const { model: m, slice: s, dm, focusId } = p;
  const camera = useCamera(FOCUS_BASE, p.camera);
  const rove = useRoving(camera.svg, ROVE);
  const [hover, setHover] = useState<string | null>(null);
  const [said, setSaid] = useState("");
  const node = m.byId.get(focusId)!;
  // a node's neighbours are its links at its own level: file links for a file, module links for a module
  const depth = Math.max(1, RANK[node.kind]) as Depth;
  const view = useMemo(() => viewAt(m, s, { depth, kind: p.kind, weak: p.weak, diff: p.diff, only: p.only }), [m, s, depth, p.kind, p.weak, p.diff, p.only]);
  const left = view.edges.filter((e) => e.from === focusId).map((e) => [e.to, e] as const);
  const right = view.edges.filter((e) => e.to === focusId).map((e) => [e.from, e] as const);
  const [card, setCard] = useState<Card | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const size = useSize(wrap);
  const camRef = useRef(camera);
  camRef.current = camera;
  useEffect(() => {
    if (!p.ctl) return;
    p.ctl.zoomBy = (f) => camRef.current.zoomBy(f);
    p.ctl.fit = () => camRef.current.home();
    p.ctl.flyTo = undefined;
    // ctl is the host's object
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const place = (i: number, count: number, side: -1 | 1): Pt => {
    const spread = Math.min(1.9, 0.34 * (count - 1));
    const a = count === 1 ? 0 : -spread / 2 + (i / (count - 1)) * spread;
    return { x: Math.round(side * Math.cos(a) * 330), y: Math.round(Math.sin(a) * 270) };
  };
  const at = (e: { clientX: number; clientY: number }, extra: Partial<Card>) => {
    const r = wrap.current?.getBoundingClientRect();
    if (r) setCard({ x: e.clientX - r.left, y: e.clientY - r.top, ...extra });
  };
  const nameOf = (id: string) => { const n = m.byId.get(id); return n ? shortName(n) : id; };

  const column = (items: (readonly [string, MEdge])[], side: -1 | 1) => items.map(([id, e], i) => {
    const other = m.byId.get(id)!;
    const pt = place(i, items.length, side);
    const hot = hover === id || (p.highlight?.has(id) ?? false);
    const d = `M0,0 C${pt.x * 0.45},0 ${pt.x * 0.55},${pt.y} ${pt.x},${pt.y}`;
    const lvl = levelOf(e.best);
    const inspect = () => !camera.moved.current && p.onEdge(e);
    const lm = menuProps({ type: "link", a: e.from, b: e.to }, p.onMenu);
    const nm = menuProps({ type: "node", id }, p.onMenu);
    const isPinned = p.pinned.has(id);
    const kinds = Object.keys(e.kinds).join(" · ");
    return (
      <g key={e.key}>
        <g className="link-hit link-hit-g" tabIndex={-1} role="button" aria-label={`Inspect ${e.count} link${e.count === 1 ? "" : "s"} with ${nameOf(id)}`} aria-haspopup="menu"
          onContextMenu={lm.onContextMenu} onPointerDown={lm.press} onClick={inspect}
          onKeyDown={(ev) => lm.menuKey(ev) || ((ev.key === "Enter" || ev.key === " ") && (ev.preventDefault(), inspect()))}
          onPointerEnter={(ev) => at(ev, { edge: e })} onPointerMove={(ev) => at(ev, { edge: e })} onPointerLeave={() => setCard(null)}>
          <path className="link-hit-path" d={d} />
          <circle className="link-hit-dot" cx={pt.x / 2} cy={pt.y / 2} r="16" />
        </g>
        <path className={`spoke ${lvl !== "exact" ? `c-${lvl}` : ""} ${hot ? "is-hot" : ""} ${e.diff && e.diff !== "unchanged" ? e.diff : ""}`} d={d} style={{ ["--so" as string]: 0.2 + 0.3 * e.best } as CSSProperties} />
        {e.fixed && <rect className="map-dia" x={pt.x / 2 - 5} y={pt.y / 2 - 5} width="10" height="10" rx="1.5" transform={`rotate(45 ${pt.x / 2} ${pt.y / 2})`} />}
        <g
          className="leaf" data-id={id} data-kind={other.kind}
          style={{ transform: `translate(${pt.x}px, ${pt.y}px)`, ["--c"]: other.service ? tintCss(dm.tintOf(other.service)) : "var(--steel)" } as CSSProperties}
          tabIndex={-1} role="button" aria-label={`Open ${shortName(other)}${isPinned ? ", pinned" : ""}, ${kinds}`} aria-haspopup="menu"
          onContextMenu={nm.onContextMenu} onPointerDown={nm.press}
          onClick={() => !camera.moved.current && p.onOpen(id)}
          onKeyDown={(ev) => nm.menuKey(ev) || ((ev.key === "Enter" || ev.key === " ") && (ev.preventDefault(), p.onOpen(id)))}
          onPointerEnter={(ev) => { setHover(id); at(ev, { node: id }); }} onPointerLeave={() => { setHover(null); setCard(null); }}
          onFocus={() => { setHover(id); setSaid(`Open ${shortName(other)}`); }} onBlur={() => setHover(null)}
        >
          <circle className="hit" r="12" />
          <circle className="ring" r="5.5" />
          {isPinned && <path className="map-pin-star" d={star(6, -6, 4.5)} />}
          <text className="lbl lbl-leaf" x={side * 13} y="4" textAnchor={side < 0 ? "end" : "start"}>
            {shortName(other)}
            <tspan className="lbl-type" dx="7">{kinds}</tspan>
          </text>
        </g>
      </g>
    );
  });

  return (
    <div className="mm" ref={wrap} onPointerLeave={() => setCard(null)}>
      <ZoomControls camera={camera} info="focus view" />
      <svg
        onKeyDown={(e) => rove.onKey(e)} onFocus={rove.onFocus} ref={camera.svg} className="graph focus lm-svg mm-graph"
        viewBox={`${camera.cam.x} ${camera.cam.y} ${camera.cam.w} ${camera.cam.h}`} onPointerDown={camera.onPointerDown} role="group"
        aria-label={`${p.label ?? ""}Links of ${shortName(node)}. Drag to pan, scroll or pinch to zoom.`}
      >
        <ellipse className="orbit" rx="330" ry="270" />
        <text className="col-head" x="-330" y="-296" textAnchor="middle">Depends on</text>
        <text className="col-head" x="330" y="-296" textAnchor="middle">Used by</text>
        {left.length === 0 && <text className="col-empty" x="-330" y="4" textAnchor="middle">No outgoing links at this date</text>}
        {right.length === 0 && <text className="col-empty" x="330" y="4" textAnchor="middle">Nothing depends on this yet</text>}
        {column(left, -1)}
        {column(right, 1)}
        <circle className="halo" r="120" />
        <circle className="core" r="46" />
        {p.pinned.has(focusId) && <path className="map-pin-star" d={star(34, -34, 9)}><title>Pinned</title></path>}
        <text className="lbl lbl-core" y="72" textAnchor="middle">
          {hubLabel(shortName(node)).map((t, i) => <tspan key={i} x="0" dy={i ? 18 : 0}>{t}</tspan>)}
        </text>
      </svg>
      {card && <HoverCard card={card} model={m} dm={dm} edges={view.edges} fan={fanIn(view.edges)} nameOf={nameOf} bounds={size} />}
      <p className="sh-sr" aria-live="polite">{said}</p>
    </div>
  );
}
