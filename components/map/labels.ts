// The SVG map's labels, placed so none covers another (FE-06). Service and module labels sat below their dots at
// fixed offsets, and a module often sits on or next to its service (the index packs modules inside the service's
// circle, round its centre), so the two names were drawn over each other. Here every label wanting a place is taken
// in priority order (what the person points at, then hubs, modules, files; busier first), tries below, above, right
// and left of its dot, and takes the first spot clear of the labels already placed and of the dots at its own level
// or above (a service's name may cross a module's dot: names are drawn over every dot). One that finds none is left
// out: the hover card and the table still name it, and the zoom line says how many are shown. Sizes are world units
// at the current zoom, so the check is done again as the camera moves. Pure, so `pnpm check` runs it
// (labels.check.ts).

export type Side = "below" | "above" | "right" | "left";

export interface LabelIn {
  id: string;
  /** The dot's centre and the clearance round it (its radius, plus whatever sits on it, such as a "+N" ring). */
  x: number;
  y: number;
  r: number;
  /** Extra clearance under the dot only (the "+N" count sits there). */
  under?: number;
  lines: string[];
  /** Font size and line height, world units. */
  size: number;
  lh: number;
  /** Average glyph width as a share of the size (wider for a mono face). */
  em?: number;
  /** Higher goes first. */
  prio: number;
  /** Shown even when nothing is free (hovered, selected): it takes its first side. */
  force?: boolean;
  /** Sides to try, in order. Default: below, above, right, left. */
  sides?: Side[];
  /** Its node's level (0 workspace, 1 service, 2 module, 3 file): it keeps off dots at this level or above. */
  rank?: number;
}

export interface LabelOut {
  side: Side;
  /** The first baseline and the anchor, relative to the dot's centre. */
  dx: number;
  dy: number;
  anchor: "start" | "middle" | "end";
}

export interface Circle { x: number; y: number; r: number; id?: string; rank?: number }
type Box = { x0: number; y0: number; x1: number; y1: number };

// the box a browser gives a line of text: Sora reaches about a full size above the baseline and a third below
const ASCENT = 0.98, DESCENT = 0.34;
const SIDES: Side[] = ["below", "above", "right", "left"];

/** Where a label's text starts and the box it covers, on one side of its dot. `gap` is the space to the dot. */
export function spot(l: LabelIn, side: Side, gap: number): { out: LabelOut; box: Box } {
  const w = Math.max(...l.lines.map((t) => t.length)) * l.size * (l.em ?? 0.62);
  const h = l.size * (ASCENT + DESCENT) + (l.lines.length - 1) * l.lh;
  let top: number, left: number, out: LabelOut;
  if (side === "below") {
    top = l.r + (l.under ?? 0) + gap; left = -w / 2;
    out = { side, dx: 0, dy: top + l.size * ASCENT, anchor: "middle" };
  } else if (side === "above") {
    top = -l.r - gap - h; left = -w / 2;
    out = { side, dx: 0, dy: top + l.size * ASCENT, anchor: "middle" };
  } else {
    top = -h / 2; left = side === "right" ? l.r + gap : -l.r - gap - w;
    out = { side, dx: side === "right" ? l.r + gap : -l.r - gap, dy: top + l.size * ASCENT, anchor: side === "right" ? "start" : "end" };
  }
  return { out, box: { x0: l.x + left, y0: l.y + top, x1: l.x + left + w, y1: l.y + top + h } };
}

const hits = (a: Box, b: Box) => a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1;
const covers = (b: Box, c: Circle) => {
  const nx = Math.max(b.x0, Math.min(c.x, b.x1)), ny = Math.max(b.y0, Math.min(c.y, b.y1));
  return Math.hypot(nx - c.x, ny - c.y) < c.r;
};

/**
 * Places `items` so no two labels overlap and none covers a dot in `dots` (its own excepted). `gap` is the space
 * between a dot and its label. Deterministic: the same input gives the same places.
 */
export function placeLabels(items: LabelIn[], dots: Circle[], gap: number): Map<string, LabelOut> {
  const order = [...items].sort((a, b) => Number(!!b.force) - Number(!!a.force) || b.prio - a.prio || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  // a coarse grid of the boxes placed so far, so a busy map stays cheap
  const cell = Math.max(1e-6, ...items.map((l) => l.size * 8));
  const grid = new Map<string, Box[]>();
  const keys = (b: Box) => {
    const out: string[] = [];
    for (let i = Math.floor(b.x0 / cell); i <= Math.floor(b.x1 / cell); i++) for (let j = Math.floor(b.y0 / cell); j <= Math.floor(b.y1 / cell); j++) out.push(`${i},${j}`);
    return out;
  };
  // a dot the label's own dot sits on can't be escaped (a module on its service), so it doesn't count
  const free = (b: Box, l: LabelIn) => {
    for (const k of keys(b)) for (const o of grid.get(k) ?? []) if (hits(b, o)) return false;
    for (const c of dots) if (c.id !== l.id && (c.rank ?? 0) <= (l.rank ?? Infinity) && Math.hypot(c.x - l.x, c.y - l.y) >= c.r && covers(b, c)) return false;
    return true;
  };
  const out = new Map<string, LabelOut>();
  for (const l of order) {
    const sides = l.sides ?? SIDES;
    let pick: { out: LabelOut; box: Box } | undefined;
    for (const s of sides) { const c = spot(l, s, gap); if (free(c.box, l)) { pick = c; break; } }
    if (!pick && l.force) pick = spot(l, sides[0], gap);
    if (!pick) continue;
    out.set(l.id, pick.out);
    for (const k of keys(pick.box)) (grid.get(k) ?? grid.set(k, []).get(k)!).push(pick.box);
  }
  return out;
}
