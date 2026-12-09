// AI-05: what the app knows about an Ask turn. The binary owns retrieval, planning, citations and wording (the run
// API, crates/cartograph-server/src/ask); the browser folds the run's events into an Answer and shows it. Every
// string in an Answer came from the server and from repository text through it, so it is shown as text only: no
// HTML, no markdown, no autolinking. Links to the map come from checked citations (decision G6), never from prose.
import type { DroppedCitation, HandleOutcome as HandleOutcomeWire, McpToolName, RunStatus, Sentence, TurnContext } from "./api/types.gen.ts";

export type { DroppedCitation, Sentence };

/** One row a tool returned this turn. A sentence cites `handle`, never a raw id. */
export interface Handle {
  handle: string; // e1, e2…
  kind: "node" | "link" | "commit";
  id: string;
  label: string;
  from: number; // the interval in which the object is true, in ms
  to: number | null; // null = still true
}

/** One tool call of the turn, from tool.call joined with its tool.result. */
export interface ToolRun {
  callId: string;
  tool: McpToolName;
  args: string; // JSON text of the arguments, shown as text
  by: "engine" | "model";
  rows?: number;
  handles: string[];
  ms?: number;
}

export type AnswerStatus = "running" | RunStatus;

export interface Answer {
  q: string;
  asOf: number; // when the question was asked, or the date it was asked about (ms)
  status: AnswerStatus;
  /** The run on the server, and how many of its events this answer has folded: where a reattach resumes. */
  run?: { id: string; after: number };
  ws: string; // the workspace the question was asked in
  req?: { mentions?: string[]; at?: string; ultra?: boolean }; // the run request beside the question
  title?: string; // from the run's stats, once it is done
  plan?: string;
  steps: string[];
  tools: ToolRun[];
  sentences: Sentence[];
  /** Text of the sentence still being written, before it is checked. Replaced by `sentence` or `answer.replace`. */
  tail?: string;
  nodes: string[]; // evidence to light on the map
  links: string[];
  handles: Handle[];
  leftOut?: number; // nodes the packer left out
  /** Sentences the citation checker took out of the answer; the answer holds none of them. */
  removed?: number;
  /** Sentences it kept: with `removed`, the "6 of 7 kept" step (board G13). */
  kept?: number;
  /** The citations that fell with the removed sentences, each with why, worded to follow "but". */
  dropped?: DroppedCitation[];
  /** Removed sentences that cited nothing at all. */
  uncited?: number;
  budget?: { used: number; limit: number }; // tokens: the estimate of what was sent, and the cap
  /** What the provider reported after the run; `costUsd` only when the registry has prices, `local` for a local provider. */
  usage?: { input: number; output: number; cachedRead: number; cacheWrite: number; costUsd?: number; local: boolean };
  by?: string; // the model that worded it; absent for the engine's own answer
  notice?: string; // something the reader should know about how this answer was produced
  ms?: number;
}

export const blank = (q: string, asOf: number, ws: string): Answer => ({
  q, asOf, ws, status: "running", steps: [], tools: [], sentences: [], nodes: [], links: [], handles: [],
});

// ---------- folding a run's events ----------

/** An event as the SSE parser hands it over. */
export interface WireEvent { id: string | null; event: string; data: string }

const obj = (v: unknown): Record<string, unknown> => (v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {});
const strs = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);
const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
const isSentence = (s: unknown): s is Sentence => {
  const o = obj(s);
  return typeof o.text === "string" && Array.isArray(o.cites);
};
const sentences = (v: unknown): Sentence[] =>
  Array.isArray(v) ? v.filter(isSentence).map((s) => ({ text: s.text, cites: strs(s.cites), p: num(s.p) ?? 0 })) : [];
const isHandle = (h: unknown): h is Handle => {
  const o = obj(h);
  return typeof o.handle === "string" && (o.kind === "node" || o.kind === "link" || o.kind === "commit") && typeof o.id === "string" && typeof o.label === "string";
};

const isDropped = (d: unknown): d is DroppedCitation => {
  const o = obj(d);
  return typeof o.handle === "string" && typeof o.why === "string";
};

/** What a problem event says, as one line of text. */
export const problemText = (p: unknown) => {
  const o = obj(p);
  return [o.what, o.why, o.action].filter((x): x is string => typeof x === "string" && !!x).join(". ").replace(/\.\.+/g, ".");
};

/**
 * Folds one event into the answer. An event at or before the last one folded is ignored, so a reattach that
 * repeats events, or a chunk replayed, changes nothing. Unknown events and malformed data are skipped.
 */
export function fold(a: Answer, ev: WireEvent): Answer {
  const pos = ev.id === null ? NaN : Number(ev.id);
  if (a.run && Number.isFinite(pos) && pos <= a.run.after) return a;
  let d: Record<string, unknown>;
  try { d = obj(JSON.parse(ev.data)); } catch { return a; }
  const next = fold1(a, ev.event, d);
  return Number.isFinite(pos) && next.run ? { ...next, run: { ...next.run, after: Math.max(pos, next.run.after) } } : next;
}

function fold1(a: Answer, event: string, d: Record<string, unknown>): Answer {
  switch (event) {
    case "run.started": {
      const id = typeof d.run_id === "string" ? d.run_id : "";
      return { ...a, run: id ? { id, after: a.run?.after ?? 0 } : a.run, by: typeof d.model === "string" ? d.model : a.by };
    }
    case "plan": return { ...a, steps: strs(d.steps) };
    case "tool.call": {
      const tool = d.tool as McpToolName;
      return { ...a, tools: [...a.tools, { callId: String(d.call_id), tool, args: JSON.stringify(d.args ?? null), by: d.by === "model" ? "model" : "engine", handles: [] }] };
    }
    case "tool.result":
      return { ...a, tools: a.tools.map((t) => (t.callId === d.call_id ? { ...t, rows: num(d.rows), handles: strs(d.handles), ms: num(d.ms) } : t)) };
    case "answer":
      return { ...a, sentences: sentences(d.sentences), tail: undefined, nodes: strs(d.nodes), links: strs(d.links) };
    case "answer.replace": return { ...a, sentences: sentences(d.sentences), tail: undefined };
    case "sentence": return isSentence(d) ? { ...a, sentences: [...a.sentences, ...sentences([d])], tail: undefined } : a;
    case "tail": return typeof d.text === "string" ? { ...a, tail: d.text } : a;
    case "budget": return { ...a, budget: { used: num(d.used_tokens) ?? 0, limit: num(d.budget_tokens) ?? 0 }, leftOut: num(d.left_out) ?? a.leftOut };
    case "usage":
      return { ...a, usage: { input: num(d.prompt_tokens) ?? 0, output: num(d.completion_tokens) ?? 0, cachedRead: num(d.cached_tokens) ?? 0, cacheWrite: num(d.cache_write_tokens) ?? 0, costUsd: num(d.cost_usd), local: d.local === true } };
    case "notice": return typeof d.text === "string" ? { ...a, notice: d.text } : a;
    case "error": return { ...a, notice: problemText(d) || "The run failed." };
    case "done": {
      const st = obj(d.stats);
      const status = d.status === "stopped" || d.status === "failed" || d.status === "fallback" ? d.status : "done";
      return {
        ...a, status, tail: undefined,
        title: typeof st.title === "string" ? st.title : a.title,
        plan: typeof st.plan === "string" ? st.plan : a.plan,
        handles: Array.isArray(st.handles) ? st.handles.filter(isHandle) : a.handles,
        leftOut: num(st.left_out) ?? a.leftOut,
        removed: num(st.removed) ?? a.removed,
        kept: num(st.kept) ?? a.kept,
        dropped: Array.isArray(st.dropped) ? st.dropped.filter(isDropped) : a.dropped,
        uncited: num(st.uncited) ?? a.uncited,
        ms: num(st.ms) ?? a.ms,
      };
    }
    default: return a; // anything newer
  }
}

// ---------- what the citation checker did, as the answer says it (board G13) ----------

/** The step row's count, "6 of 7 kept", once the run's stats have it. */
export function keptLine(a: Answer): string | null {
  if (a.removed === undefined) return null;
  const kept = a.kept ?? a.sentences.length;
  const all = kept + a.removed;
  return all > 0 ? `${kept} of ${all} kept` : null;
}

/** One dropped citation in the notice: "The model cited <label>, but <why>." */
export interface DroppedLine { lead: string; label: string; why: string }

/** The removal notice under the answer, in the board's words. */
export interface RemovalNotice { head: string; cites: DroppedLine[]; more: number; tail: string }

const DROPPED_SHOWN = 3;
const plural = (n: number, one: string, many: string) => (n === 1 ? one : many);

/**
 * Board G13: "1 citation was dropped. The model cited <s>refunds/voidInvoice.ts:20</s>, but that line doesn't call
 * insert. The sentence that relied on it was removed." Null when nothing was removed. A removed sentence that cited
 * nothing has no citation to name, so it is counted on its own.
 */
export function removalNotice(a: Answer): RemovalNotice | null {
  const removed = a.removed ?? 0;
  if (removed <= 0) return null;
  const dropped = a.dropped ?? [];
  const uncited = Math.min(a.uncited ?? (dropped.length ? 0 : removed), removed);
  const relied = removed - uncited;
  if (!dropped.length || relied <= 0) {
    return {
      head: `${removed} ${plural(removed, "sentence was", "sentences were")} removed.`, cites: [], more: 0,
      tail: `${plural(removed, "It", "They")} cited nothing the index could check.`,
    };
  }
  const who = a.by ? "The model" : "The answer";
  const label = (h: string) => a.handles.find((x) => x.handle === h)?.label ?? h;
  const cites = dropped.slice(0, DROPPED_SHOWN).map((d, i) => ({ lead: i === 0 ? `${who} cited` : "It also cited", label: label(d.handle), why: d.why }));
  const n = dropped.length;
  let tail = relied === 1
    ? `The sentence that relied on ${plural(n, "it", "them")} was removed.`
    : `The ${relied} sentences that relied on them were removed.`;
  if (uncited > 0) tail += ` ${uncited} more ${plural(uncited, "sentence", "sentences")} cited nothing the index could check and ${plural(uncited, "was", "were")} removed.`;
  return { head: `${n} ${plural(n, "citation was", "citations were")} dropped.`, cites, more: n - cites.length, tail };
}

/** "2 more are listed under Inspect retrieval." */
export const moreText = (n: number) => `${n} more ${plural(n, "is", "are")} listed under Inspect retrieval.`;

/** The notice as plain text, as it reads on screen. */
export const removalText = (r: RemovalNotice) =>
  [r.head, ...r.cites.map((c) => `${c.lead} ${c.label}, but ${c.why}.`), ...(r.more ? [moreText(r.more)] : []), r.tail].join(" ");

/** Sentences grouped by paragraph, in order. */
export function paragraphs(sentences: Sentence[]): Sentence[][] {
  const out: Sentence[][] = [];
  let at: number | null = null;
  for (const s of sentences) {
    if (at === null || s.p !== at) out.push([]);
    at = s.p;
    out[out.length - 1].push(s);
  }
  return out;
}

// ---------- the retrieval inspector (AI-17) ----------

/** What a turn's model was given and what became of each row; `GET …/ask/turns/{id}/context`. */
export type Context = TurnContext;
export type HandleOutcome = HandleOutcomeWire;

/** The server's id for the turn a run wrote: `{run}-t1`. */
export const turnIdOf = (a: Answer): string | null => (a.run ? `${a.run.id}-t1` : null);

export function isContext(v: unknown): v is Context {
  const o = obj(v);
  return typeof o.system === "string" && Array.isArray(o.handles) && Array.isArray(o.blocks) && Array.isArray(o.tools) && typeof o.budget === "number" && typeof obj(o.tokens).estimated === "number";
}

/** One line of the evidence table: from the stored context when it has loaded, else from what the run's events carried. */
export interface EvidenceRow { handle: string; kind: string; label: string; reachedBy: string; outcome: HandleOutcome; score: number | null }

export function evidenceRows(a: Answer, ctx: Context | null): EvidenceRow[] {
  if (ctx) {
    return ctx.handles.map((h) => ({ handle: h.handle, kind: h.kind, label: h.label, reachedBy: h.reached_by ?? "", outcome: h.outcome, score: h.score ?? null }));
  }
  const cited = new Set(a.sentences.flatMap((s) => s.cites));
  return a.handles.map((h) => ({
    handle: h.handle, kind: h.kind, label: h.label, score: null,
    reachedBy: a.tools.find((t) => t.handles.includes(h.handle))?.tool ?? "",
    outcome: cited.has(h.handle) ? "cited" : "context",
  }));
}

export const OUTCOME_TEXT: Record<HandleOutcome, string> = {
  cited: "Cited", context: "Context", dropped: "Left out: over budget", cut: "Context, label cut",
};

/** The plain text of an answer, for Copy. */
export const answerText = (a: Answer) => `${a.title ?? a.q}\n\n${paragraphs(a.sentences).map((p) => p.map((s) => s.text).join(" ")).join("\n\n")}`;

// ---------- the composer ----------

export const SUGGESTIONS = [
  "What breaks if I change schema.ts?",
  "How does checkout reach stripeAdapter?",
  "What changed in billing since June?",
  "What does auth-service do?",
];

/** The "/" commands the composer knows by name. The list it offers comes from GET …/ask/commands, so the CLI and the
 *  app agree (AI-05); this one types the ids and is what the list falls back to before the server has answered. */
export const TOOLS = [
  { id: "impact", label: "/impact", hint: "What breaks if a file, module or service changes", args: "@node" },
  { id: "path", label: "/path", hint: "How one node reaches another", args: "@from @to" },
  { id: "describe", label: "/describe", hint: "What a node does, and what it uses and is used by", args: "@node" },
  { id: "changes", label: "/changes", hint: "Links added and removed since a date", args: "[@node] since June" },
] as const;
export type ToolId = (typeof TOOLS)[number]["id"];

/** A node picked with "@": the text inserted for it and the exact id it stands for. */
export interface Ref { token: string; id: string }

/** Splits composer text into the question, the "/" tool (only at the very start) and the "@" nodes still present, in order. */
export function parseComposer(text: string, refs: Ref[]): { text: string; tool?: ToolId; ids: string[] } {
  const m = /^\/(\w+)\s*/.exec(text);
  const tool = m && TOOLS.some((t) => t.id === m[1]) ? (m[1] as ToolId) : undefined;
  const ids = refs
    .map((r) => ({ id: r.id, at: text.indexOf(r.token) }))
    .filter((r) => r.at >= 0)
    .sort((a, b) => a.at - b.at)
    .map((r) => r.id);
  return { text: tool ? text.slice(m![0].length) : text, tool, ids };
}
