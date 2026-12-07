// AI-05: the run's events folded into an answer, through chunking, dropped connections and reattach (ruling N8).
// Run: pnpm check
import assert from "node:assert/strict";
import { blank, fold, keptLine, paragraphs, parseComposer, removalNotice, removalText, type Answer } from "../ask.ts";
import { backoff, follow, MAX_MENTIONS, pump, runRequest } from "./run.ts";

// ---------- a run as the server writes it: ids count from 1, a heartbeat is a comment ----------

const handles = [
  { handle: "e1", kind: "node", id: "n1", label: "schema.ts", from: 0, to: null },
  { handle: "e2", kind: "link", id: "l1", label: "checkout.ts imports schema.ts", from: 1000, to: null },
];
const run: [string, unknown][] = [
  ["run.started", { run_id: "r1-abc", thread_id: "th-r1-abc", turn_id: "r1-abc-t1", model: null }],
  ["plan", { steps: ["Follow \"used by\" links from the node until nothing new appears."] }],
  ["tool.call", { call_id: "c1", tool: "impact", args: { id: "n1" }, by: "engine" }],
  ["tool.result", { call_id: "c1", rows: 2, handles: ["e1", "e2"], ms: 3 }],
  ["answer", {
    nodes: ["n1"], links: ["l1"],
    sentences: [
      { text: "2 files depend on <b>schema.ts</b>.", cites: ["e1"], p: 0 },
      { text: "checkout.ts imports it.", cites: ["e2"], p: 1 },
    ],
  }],
  ["done", { status: "done", stats: { plan: "impact", title: "If you change schema.ts", handles, left_out: 4, ms: 9 } }],
];
const frame = (i: number, nl = "\n") => `id: ${i + 1}${nl}event: ${run[i][0]}${nl}data: ${JSON.stringify(run[i][1])}${nl}${nl}`;
const text = (from = 0, nl = "\n") => run.slice(from).map((_, k) => frame(from + k, nl) + (k === 1 ? `:${nl}${nl}` : "")).join("");

const enc = new TextEncoder();
const body = (chunks: string[]) => new ReadableStream<Uint8Array>({ start(c) { for (const x of chunks) c.enqueue(enc.encode(x)); c.close(); } });
const res = (chunks: string[]) => ({ body: body(chunks) }) as unknown as Response;
const split = (s: string, n: number) => Array.from({ length: Math.ceil(s.length / n) }, (_, i) => s.slice(i * n, (i + 1) * n));
const fresh = (): Answer => blank("What breaks if I change schema.ts?", 0, "northwind");
const wait = async () => {};

const foldAll = async (chunks: string[], a: Answer = fresh()) => {
  await pump(body(chunks), (evs) => { for (const e of evs) a = fold(a, e); });
  return a;
};

// the same answer however the bytes are cut: whole, in 7s, byte by byte, in the middle of a CRLF pair
const whole = await foldAll([text()]);
assert.equal(whole.status, "done");
assert.equal(whole.title, "If you change schema.ts");
assert.equal(whole.plan, "impact");
assert.deepEqual(whole.tools.map((t) => [t.callId, t.tool, t.rows, t.handles.join()]), [["c1", "impact", 2, "e1,e2"]]);
assert.equal(whole.tools[0].by, "engine");
assert.equal(whole.handles.length, 2);
assert.equal(whole.leftOut, 4);
assert.deepEqual(whole.nodes, ["n1"]);
assert.equal(whole.run?.after, 6, "six events folded");
for (const n of [1, 2, 7, 64]) assert.deepEqual(await foldAll(split(text(), n)), whole, `chunks of ${n}`);
assert.deepEqual(await foldAll(split(text(0, "\r\n"), 5)), whole, "CRLF line ends, split anywhere");
assert.deepEqual(await foldAll([text().slice(0, 40), "", text().slice(40)]), whole, "an empty chunk");

// text stays text: nothing here parses markup, markdown or links
assert.equal(whole.sentences[0].text, "2 files depend on <b>schema.ts</b>.");
assert.deepEqual(paragraphs(whole.sentences).map((p) => p.length), [1, 1], "p groups sentences into paragraphs");
assert.deepEqual(paragraphs([{ text: "a", cites: [], p: 0 }, { text: "b", cites: [], p: 0 }, { text: "c", cites: [], p: 1 }]).map((p) => p.length), [2, 1]);

// a malformed event, an unknown one and a handle that isn't one are skipped, not trusted
{
  let a = fresh();
  a = fold(a, { id: "1", event: "run.started", data: JSON.stringify({ run_id: "r9" }) });
  a = fold(a, { id: "2", event: "plan", data: "{not json" });
  a = fold(a, { id: "3", event: "from.the.future", data: "{}" });
  a = fold(a, { id: "4", event: "done", data: JSON.stringify({ status: "done", stats: { handles: [{ handle: 1 }, { handle: "e1", kind: "node", id: "x", label: "ok", from: 0, to: null }] } }) });
  assert.deepEqual(a.steps, []);
  assert.deepEqual(a.handles.map((h) => h.handle), ["e1"]);
  assert.equal(a.status, "done");
}

// the model's path: sentences arrive one by one, a tail is replaced, a notice and a problem are text
{
  let a = fresh();
  const ev = (event: string, data: unknown, id: number) => { a = fold(a, { id: String(id), event, data: JSON.stringify(data) }); };
  ev("run.started", { run_id: "r2", model: "claude-test" }, 1);
  ev("tail", { text: "The billing serv" }, 2);
  assert.equal(a.tail, "The billing serv");
  ev("sentence", { text: "The billing service calls auth.", cites: ["e1"], p: 0 }, 3);
  assert.equal(a.tail, undefined);
  ev("notice", { text: "Two sentences had no checked source." }, 4);
  ev("answer.replace", { sentences: [{ text: "Fixed.", cites: [], p: 0 }] }, 5);
  assert.deepEqual(a.sentences.map((s) => s.text), ["Fixed."]);
  assert.equal(a.by, "claude-test");
  ev("error", { what: "the model refused", why: "it was overloaded", action: "ask again" }, 6);
  assert.equal(a.notice, "the model refused. it was overloaded. ask again");
  ev("done", { status: "fallback", stats: {} }, 7);
  assert.equal(a.status, "fallback");
  assert.equal(a.removed, undefined);
}

// the count of sentences the checker removed comes from the done stats; the answer holds none of them
{
  let a = fresh();
  a = fold(a, { id: "1", event: "sentence", data: JSON.stringify({ text: "Kept.", cites: ["e1"], p: 0 }) });
  a = fold(a, { id: "2", event: "done", data: JSON.stringify({ status: "done", stats: { removed: 2 } }) });
  assert.equal(a.removed, 2);
  assert.deepEqual(a.sentences.map((s) => s.text), ["Kept."]);
  // no kept count from an older server: the sentences on screen are the kept ones
  assert.equal(keptLine(a), "1 of 3 kept");
  // and no citation detail: the notice counts sentences
  assert.equal(removalText(removalNotice(a)!), "2 sentences were removed. They cited nothing the index could check.");
}

// board G13: the "6 of 7 kept" step and the notice in the board's words, the label from the handle table
{
  let a: Answer = { ...fresh(), by: "llama3.1" };
  a = fold(a, { id: "1", event: "done", data: JSON.stringify({ status: "done", stats: {
    kept: 6, removed: 1, uncited: 0, handles,
    dropped: [{ handle: "e1", why: "the sentence names voidInvoice, which no cited handle stands for" }],
  } }) });
  assert.equal(keptLine(a), "6 of 7 kept");
  assert.equal(
    removalText(removalNotice(a)!),
    "1 citation was dropped. The model cited schema.ts, but the sentence names voidInvoice, which no cited handle stands for. The sentence that relied on it was removed.",
  );
  // the engine's own wording, a handle the table lacks, and a sentence that cited nothing
  a = fold(fresh(), { id: "1", event: "done", data: JSON.stringify({ status: "done", stats: {
    kept: 3, removed: 3, uncited: 1, handles,
    dropped: [
      { handle: "e9", why: "that citation is not in this turn's results" },
      { handle: "e2", why: "that citation is not true on the date asked about" },
    ],
  } }) });
  assert.equal(keptLine(a), "3 of 6 kept");
  assert.equal(
    removalText(removalNotice(a)!),
    "2 citations were dropped. The answer cited e9, but that citation is not in this turn's results. It also cited checkout.ts imports schema.ts, but that citation is not true on the date asked about. The 2 sentences that relied on them were removed. 1 more sentence cited nothing the index could check and was removed.",
  );
  // nothing removed: the row still says what the check kept, and there is no notice
  a = fold(fresh(), { id: "1", event: "done", data: JSON.stringify({ status: "done", stats: { kept: 4, removed: 0, dropped: [] } }) });
  assert.equal(keptLine(a), "4 of 4 kept");
  assert.equal(removalNotice(a), null);
  // malformed entries are skipped
  a = fold(fresh(), { id: "1", event: "done", data: JSON.stringify({ status: "done", stats: { removed: 1, dropped: [{ handle: 3 }, "x"] } }) });
  assert.deepEqual(a.dropped, []);
}

// ---------- a dropped connection, and reattach with ?after= ----------

// The server's side: `attach(after)` is the log from event `after` on. A connection that drops is a stream that ends early.
const opens: string[] = [];
const server = (drops: number[]) => async (a: Answer): Promise<Response> => {
  const after = a.run?.after;
  opens.push(after === undefined ? "POST" : `GET after=${after}`);
  const from = after ?? 0;
  const cut = drops.shift();
  const events = run.slice(from).map((_, k) => frame(from + k)).slice(0, cut);
  return res(events);
};

{
  opens.length = 0;
  const seen: Answer[] = [];
  const a = await follow(fresh(), server([3, 1]), (x) => seen.push(x), new AbortController().signal, wait);
  assert.deepEqual(opens, ["POST", "GET after=3", "GET after=4"], "each reattach resumes after the events already folded");
  assert.deepEqual({ ...a, run: undefined }, { ...whole, run: undefined }, "the same answer as a run that never dropped");
  assert.equal(a.tools.length, 1, "no event twice");
  assert.equal(a.run?.after, 6);
  assert.ok(seen.length >= 3 && seen.at(-1) === a);
}

// a reload: the answer was saved at event 4 (JSON through localStorage), and the run goes on from there
{
  opens.length = 0;
  let saved = fresh();
  await pump(body([text().slice(0, text().indexOf("id: 5"))]), (evs) => { for (const e of evs) saved = fold(saved, e); });
  assert.equal(saved.status, "running");
  assert.equal(saved.run?.after, 4);
  const reloaded = JSON.parse(JSON.stringify(saved)) as Answer;
  const a = await follow(reloaded, server([]), () => {}, new AbortController().signal, wait);
  assert.deepEqual(opens, ["GET after=4"], "reattach, not a new run");
  assert.equal(a.status, "done");
  assert.equal(a.title, "If you change schema.ts");
}

// a server that repeats events (a reattach from too early) changes nothing
{
  const a = await follow(fresh(), async () => res([text(), text()]), () => {}, new AbortController().signal, wait);
  assert.deepEqual({ ...a, run: undefined }, { ...whole, run: undefined });
}

// the run is gone from the server (restarted, or forgotten): the answer says so and keeps what it had
{
  let saved = fresh();
  await pump(body([frame(0), frame(1)]), (evs) => { for (const e of evs) saved = fold(saved, e); });
  const gone = Object.assign(new Error("no such run"), { code: "not_found", status: 404, what: "no such run", why: "it finished long ago", try_: "ask again" });
  const a = await follow(saved, async () => { throw gone; }, () => {}, new AbortController().signal, wait);
  assert.equal(a.status, "failed");
  assert.match(a.notice!, /no longer on the server/);
  assert.deepEqual(a.steps, saved.steps);
}

// two runs already going: the refusal's own words are the notice
{
  const busy = Object.assign(new Error("x"), { code: "too_many_requests", status: 429, what: "two questions are already running", why: "the server runs 2 Ask runs at a time", try_: "wait for one to finish, or stop it" });
  const a = await follow(fresh(), async () => { throw busy; }, () => {}, new AbortController().signal, wait);
  assert.equal(a.status, "failed");
  assert.equal(a.notice, "two questions are already running. the server runs 2 Ask runs at a time. wait for one to finish, or stop it");
}

// the binary stops answering: back off, retry, and give up with a message that says what to do
{
  const waits: number[] = [];
  let n = 0;
  const off = Object.assign(new Error("offline"), { code: "offline", status: 0 });
  let saved = fresh();
  await pump(body([frame(0)]), (evs) => { for (const e of evs) saved = fold(saved, e); });
  const a = await follow(saved, async () => { n++; throw off; }, () => {}, new AbortController().signal, async (ms) => { waits.push(ms); });
  assert.equal(a.status, "failed");
  assert.match(a.notice!, /reload to reattach/);
  assert.equal(n, 6, "six tries in a row");
  assert.deepEqual(waits.slice(0, 3), [backoff(1), backoff(2), backoff(3)]);
  assert.ok(waits.every((w) => w <= 8000));
  assert.equal(backoff(0), 500);
}

// a connection that drops before run.started leaves no run to reattach to
{
  const a = await follow(fresh(), async () => res([]), () => {}, new AbortController().signal, wait);
  assert.equal(a.status, "failed");
}

// Stop: the signal ends the read, and follow gives back what had arrived without calling it a failure
{
  const ac = new AbortController();
  const hang = new ReadableStream<Uint8Array>({
    start(c) { c.enqueue(enc.encode(frame(0) + frame(1))); },
  });
  const p = follow(fresh(), async () => ({ body: hang }) as unknown as Response, () => {}, ac.signal, wait);
  await new Promise((r) => setTimeout(r, 20));
  ac.abort();
  const a = await p;
  assert.equal(a.status, "running", "the store marks it stopped; follow doesn't invent a status");
  assert.deepEqual(a.steps.length, 1);
  assert.equal(a.notice, undefined);
}

// ---------- the request is a closed schema ----------

{
  const r = runRequest("/impact @schema.ts", { mentions: ["n1", "n1", "n2"], at: "2026-03-01T00:00:00Z", thread: "th-1", ultra: true });
  assert.deepEqual(r, { question: "/impact @schema.ts", mentions: ["n1", "n2"], at: "2026-03-01T00:00:00Z", thread_id: "th-1", ultra: true });
  assert.deepEqual(Object.keys(runRequest("hi")), ["question"], "nothing but what was set");
  assert.equal(runRequest("hi", { mentions: Array.from({ length: 50 }, (_, i) => `n${i}`) }).mentions!.length, MAX_MENTIONS);
  for (const k of Object.keys(r)) assert.ok(["question", "mentions", "at", "thread_id", "ultra"].includes(k));
  assert.ok(!/key|base_?url|secret|token/i.test(JSON.stringify(r)), "no key or endpoint can ride in the request");
}

// ---------- the composer: "@" picks and "/" commands ----------

{
  const p = parseComposer("/impact @schema.ts ", [{ token: "@schema.ts", id: "n-schema" }, { token: "@gone", id: "x" }]);
  assert.equal(p.tool, "impact");
  assert.deepEqual(p.ids, ["n-schema"], "refs whose token was deleted are dropped");
  assert.equal(p.text, "@schema.ts ");
  assert.deepEqual(parseComposer("/path @b @a", [{ token: "@a", id: "A" }, { token: "@b", id: "B" }]).ids, ["B", "A"], "mentions keep the order of the text");
  assert.equal(parseComposer("what about a/b", []).tool, undefined, "\"/\" only counts at the start");
  assert.equal(parseComposer("/nope x", []).tool, undefined);
  assert.equal(parseComposer("/changes since June", []).tool, "changes");
  assert.deepEqual(parseComposer("plain question", []), { text: "plain question", tool: undefined, ids: [] });
}

console.log("ask run ok");
