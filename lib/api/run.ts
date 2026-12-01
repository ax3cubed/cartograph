// AI-05: reading a run's event stream and keeping an answer on it through dropped connections. No browser and no
// network in here: `follow` is given the functions that open streams, so the checks can drop a connection mid-run.
import { SseParser } from "./sse.ts";
import { fold, problemText, type Answer, type WireEvent } from "../ask.ts";
import type { RunRequest } from "./types.gen.ts";

/** The server refuses more mentions than this. */
export const MAX_MENTIONS = 20;

/** The body of a run: nothing but the closed schema. `at` is a date or a commit; absent means now. */
export function runRequest(question: string, o: { mentions?: string[]; at?: string; thread?: string; ultra?: boolean } = {}): RunRequest {
  const req: RunRequest = { question };
  if (o.mentions?.length) req.mentions = [...new Set(o.mentions)].slice(0, MAX_MENTIONS);
  if (o.at) req.at = o.at;
  if (o.thread) req.thread_id = o.thread;
  if (o.ultra) req.ultra = true;
  return req;
}

// ---------- reading a stream ----------

/** Reads `body` to its end, handing over each chunk's whole events at once (so a burst is one repaint). Chunks may
 *  split anywhere. Returns when the server ends the stream or `signal` aborts. */
export async function pump(body: ReadableStream<Uint8Array> | null, onEvents: (events: WireEvent[]) => void, signal?: AbortSignal): Promise<void> {
  if (!body) return;
  const parser = new SseParser();
  const dec = new TextDecoder();
  const reader = body.getReader();
  const onAbort = () => { reader.cancel().catch(() => {}); };
  signal?.addEventListener("abort", onAbort);
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const events = parser.push(dec.decode(value, { stream: true }));
      if (events.length) onEvents(events);
    }
  } catch (e) {
    if (!signal?.aborted) throw e;
  } finally {
    signal?.removeEventListener("abort", onAbort);
  }
}

const sleep = (ms: number, signal: AbortSignal) =>
  new Promise<void>((done) => {
    const t = setTimeout(done, ms);
    signal.addEventListener("abort", () => { clearTimeout(t); done(); }, { once: true });
  });

/** Gives up after this many reattaches in a row that brought nothing. */
const MAX_REATTACH = 6;
/** Backoff between reattaches: 0.5 s, doubling to 8 s. */
export const backoff = (n: number) => Math.min(500 * 2 ** n, 8000);

/** The server answered with an error a retry won't change (a 4xx), as the client's RequestError carries it. */
function refusal(e: unknown): { what: string; why: string; action: string } | null {
  const r = e as { status?: unknown; code?: unknown; what?: unknown; why?: unknown; try_?: unknown } | null;
  if (typeof r?.status !== "number" || r.status < 400 || r.status >= 500 || r.code === "offline") return null;
  return { what: String(r.what ?? ""), why: String(r.why ?? ""), action: String(r.try_ ?? "") };
}

const failed = (a: Answer, text: string): Answer => ({ ...a, status: "failed", tail: undefined, notice: a.notice ?? text });

/**
 * Drives one answer to its end. `open` gives the stream to read: a new run while the answer has none, otherwise the
 * run's events after those already folded. A stream that ends before `done` is a dropped connection, not a finished
 * run, so it reattaches (backing off) until `done`, Stop (`signal`), or the run is gone from the server.
 * `onAnswer` hears every version, once per chunk. Returns the last one.
 */
export async function follow(
  a0: Answer,
  open: (a: Answer, signal: AbortSignal) => Promise<Response>,
  onAnswer: (a: Answer) => void,
  signal: AbortSignal,
  wait: (ms: number, signal: AbortSignal) => Promise<void> = sleep,
): Promise<Answer> {
  let a = a0;
  let idle = 0; // reattaches in a row that folded nothing
  while (a.status === "running" && !signal.aborted) {
    const before = a.run?.after ?? -1;
    try {
      const res = await open(a, signal);
      await pump(res.body, (events) => {
        for (const ev of events) a = fold(a, ev);
        onAnswer(a);
      }, signal);
    } catch (e) {
      if (signal.aborted) break;
      // The server answered no: the run is over, forgotten, or never started. Nothing to reattach to.
      const r = refusal(e);
      if (r) {
        a = failed(a, a.run ? "The run is no longer on the server, so the rest of this answer can't be shown. Ask again." : problemText(r));
        break;
      }
    }
    if (a.status !== "running" || signal.aborted) break;
    if (!a.run) { a = failed(a, "The connection dropped before the run started. Ask again."); break; }
    idle = (a.run.after ?? -1) > before ? 0 : idle + 1;
    if (idle >= MAX_REATTACH) { a = failed(a, "The connection to Cartograph was lost. The run may still be going; reload to reattach."); break; }
    await wait(backoff(idle), signal);
  }
  onAnswer(a);
  return a;
}
