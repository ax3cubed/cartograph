// FE-17: the map's view state as one schema (architecture 4.4):
//   #v=1&t=&lod=&focus=&trace=&commit=&cmp=&kinds=&minc=&view=&q=&mode=
//   cartograph://<workspace-name>/<route>#<the same hash>
// A link comes from another person, so everything here is input. parse() reads against the schema: unknown keys
// and bad values are dropped, every length is capped, and no field is ever used as a route or a URL. The ids it
// returns (focus, trace, commit) are only names to look up: the app resolves them through the API and ignores
// the ones that aren't in the index. Plain TypeScript, so a node check and a fuzzer can run it.

export const VERSION = 1;
/** A link stays under this many characters (FE-17 Scale). */
export const MAX_LINK = 2000;
/** Anything longer than this isn't read at all. */
const MAX_INPUT = 4000;
const MAX_ID = 256;
const MAX_Q = 120;
const MAX_WS = 100;
const MAX_MS = 8.64e15;

export const LODS = ["service", "module", "file"] as const;
export const KINDS = ["imports", "calls", "http", "event", "db"] as const;
export const VIEWS = ["map", "table", "side"] as const;
export type Lod = (typeof LODS)[number];
export type Kind = (typeof KINDS)[number];
export const MODES = ["network", "adaptive", "ontology"] as const;
export type ViewMode = (typeof VIEWS)[number];
export type MapMode = (typeof MODES)[number];

export interface ViewState {
  /** The date, a local YYYY-MM-DD. */
  t?: string;
  lod?: Lod;
  /** Node ids: names to look up, never addresses. */
  focus?: string;
  trace?: string;
  /** A commit sha, 7 to 64 hex digits. */
  commit?: string;
  /** Compare: two instants in ms. */
  cmp?: { a: number; b: number };
  /** Link kinds shown; absent means all. */
  kinds?: Kind[];
  /** Minimum confidence, 0 to 1. */
  minc?: number;
  /** Map, table, or compare side by side. */
  view?: ViewMode;
  /** The path filter. */
  q?: string;
  /** The map's layout. Optional, so links written before it still parse. */
  mode?: MapMode;
  /** In-app only (the views' links): the route to come back to. Never put in a share link. */
  back?: string;
}

/** The routes a link may name, by their own constants: the input picks one, it is never used itself. Keep in step with VIEW_TABS. */
export const ROUTES = ["/", "/entrypoints", "/contracts", "/concepts", "/coverage", "/impact", "/rules"] as const;

/** `back=` must be a path on this app: starts with / and not //, and no backslash tricks. */
export const safeBack = (v: string | null | undefined): string | null =>
  typeof v === "string" && v.length <= 200 && v.startsWith("/") && !v.startsWith("//") && !/[\\\u0000-\u001f\u007f]/.test(v) ? v : null;

// eslint-disable-next-line no-control-regex
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/;
const LONE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/; // encodeURIComponent throws on these
const text = (v: string | null, max: number): string | undefined => (v && v.length <= max && !CONTROL.test(v) && !LONE.test(v) ? v : undefined);

const day = (v: string | null): string | undefined => {
  const m = v && /^(\d{4})-(\d{2})-(\d{2})$/.exec(v);
  if (!m) return undefined;
  const d = new Date(Date.UTC(+m[1], +m[2] - 1, +m[3]));
  return d.getUTCFullYear() === +m[1] && d.getUTCMonth() === +m[2] - 1 && d.getUTCDate() === +m[3] && +m[1] >= 1970 ? v : undefined;
};

const instant = (v: string): number | undefined => {
  if (!/^[0-9a-z]{1,12}$/.test(v)) return undefined;
  const n = parseInt(v, 36);
  return Number.isSafeInteger(n) && n >= 0 && n <= MAX_MS ? n : undefined;
};

/** Reads a hash (with or without the leading #). Never throws; always returns a state that passes the schema. */
export function parse(input: string): ViewState {
  const out: ViewState = {};
  if (typeof input !== "string" || input.length > MAX_INPUT) return out;
  let p: URLSearchParams;
  try { p = new URLSearchParams(input.startsWith("#") ? input.slice(1) : input); } catch { return out; }
  // a version this build doesn't know isn't guessed at; a hash with none is an in-app link
  const v = p.get("v");
  if (v !== null && v !== String(VERSION)) return out;
  const t = day(p.get("t")); if (t) out.t = t;
  const lod = p.get("lod"); if (LODS.includes(lod as Lod)) out.lod = lod as Lod;
  const focus = text(p.get("focus"), MAX_ID); if (focus) out.focus = focus;
  const trace = text(p.get("trace"), MAX_ID); if (trace) out.trace = trace;
  const commit = p.get("commit"); if (commit && /^[0-9a-fA-F]{7,64}$/.test(commit)) out.commit = commit.toLowerCase();
  const cmp = p.get("cmp")?.split(".");
  if (cmp?.length === 2) { const a = instant(cmp[0]), b = instant(cmp[1]); if (a !== undefined && b !== undefined) out.cmp = { a, b }; }
  const kinds = p.get("kinds");
  if (kinds && kinds.length <= 100) {
    const k = KINDS.filter((x) => kinds.split(",").includes(x));
    if (k.length) out.kinds = k;
  }
  const minc = p.get("minc");
  if (minc && /^(0|1|0?\.\d{1,2}|1\.0{1,2})$/.test(minc)) out.minc = Math.round(Number(minc) * 100) / 100;
  const view = p.get("view"); if (VIEWS.includes(view as ViewMode)) out.view = view as ViewMode;
  const q = text(p.get("q"), MAX_Q); if (q) out.q = q;
  const mode = p.get("mode"); if (MODES.includes(mode as MapMode)) out.mode = mode as MapMode;
  const back = safeBack(p.get("back")); if (back) out.back = back;
  return out;
}

const enc = (s: string) => encodeURIComponent(s).replace(/%2F/gi, "/").replace(/%3A/gi, ":").replace(/%2C/gi, ",");

/** The hash for a state, without the #. Fields that fail the schema are left out, so parse(serialise(s)) is s for any valid s. */
export function serialise(s: ViewState): string {
  const clean = parse(`v=${VERSION}&` + new URLSearchParams(Object.entries(wire(s))).toString());
  const f = wire(clean);
  const parts = [`v=${VERSION}`];
  for (const k of ["t", "lod", "focus", "trace", "commit", "cmp", "kinds", "minc", "view", "q", "mode", "back"] as const) if (f[k] !== undefined) parts.push(`${k}=${enc(f[k]!)}`);
  return parts.join("&");
}

/** The state as the strings the hash carries. */
function wire(s: ViewState): Partial<Record<"t" | "lod" | "focus" | "trace" | "commit" | "cmp" | "kinds" | "minc" | "view" | "q" | "mode" | "back", string>> {
  const w: ReturnType<typeof wire> = {};
  if (s.t !== undefined) w.t = s.t;
  if (s.lod !== undefined) w.lod = s.lod;
  if (s.focus !== undefined) w.focus = s.focus;
  if (s.trace !== undefined) w.trace = s.trace;
  if (s.commit !== undefined) w.commit = s.commit;
  if (s.cmp && Number.isSafeInteger(s.cmp.a) && Number.isSafeInteger(s.cmp.b) && s.cmp.a >= 0 && s.cmp.b >= 0) w.cmp = `${s.cmp.a.toString(36)}.${s.cmp.b.toString(36)}`;
  // a set is sorted and unique, and all five kinds is the same as none
  if (s.kinds?.length) { const k = KINDS.filter((x) => s.kinds!.includes(x)); if (k.length < KINDS.length) w.kinds = k.join(","); }
  if (s.minc !== undefined && s.minc >= 0 && s.minc <= 1) w.minc = String(Math.round(s.minc * 100) / 100);
  if (s.view !== undefined) w.view = s.view;
  if (s.q !== undefined) w.q = s.q;
  if (s.mode !== undefined) w.mode = s.mode;
  if (s.back !== undefined) w.back = s.back;
  return w;
}

/** The state a reader of the link gets: serialise() then parse(), so what is written is what is read. */
export const normalise = (s: ViewState): ViewState => parse(serialise(s));

/**
 * A share link: cartograph://<workspace>/<route>#<hash>. Never longer than MAX_LINK: when the state is too long
 * for it, the least important fields go first (the filter text, then the trace, the focus, the kinds). The back
 * route is a way home for this machine and is never in a link.
 */
export function toLink(workspace: string, route: (typeof ROUTES)[number], s: ViewState): string {
  const r = ROUTES.includes(route) ? route : "/";
  const head = `cartograph://${encodeURIComponent(workspace.slice(0, MAX_WS).replace(LONE, "�"))}${r}#`;
  const state: ViewState = { ...s };
  delete state.back;
  for (const drop of [null, "q", "trace", "focus", "kinds", "cmp", "mode"] as const) {
    if (drop) delete state[drop];
    const link = head + serialise(state);
    if (link.length <= MAX_LINK) return link;
  }
  return head + `v=${VERSION}`;
}

export interface ParsedLink { workspace: string; route: (typeof ROUTES)[number]; state: ViewState }

/** Reads a pasted link. Null when it isn't a cartograph:// link with a workspace name and a known route. */
export function parseLink(input: string): ParsedLink | null {
  if (typeof input !== "string") return null;
  const raw = input.trim();
  if (raw.length > MAX_INPUT) return null;
  const m = /^cartograph:\/\/([^/#?]+)(\/[^#?]*)?(?:#([\s\S]*))?$/i.exec(raw);
  if (!m) return null;
  let workspace: string;
  try { workspace = decodeURIComponent(m[1]); } catch { return null; }
  if (!workspace || workspace.length > MAX_WS || CONTROL.test(workspace) || LONE.test(workspace)) return null;
  const path = (m[2] ?? "/").replace(/(.)\/$/, "$1");
  const route = ROUTES.find((x) => x === path);
  if (!route) return null;
  return { workspace, route, state: parse(m[3] ?? "") };
}
