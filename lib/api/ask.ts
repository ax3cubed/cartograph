// AI-05: the run API from the browser. POST …/ask/runs answers with the run's event stream; GET …/runs/{id}/events?after=
// reattaches to it; DELETE …/runs/{id} is Stop. Reads use fetch, not EventSource, which can't POST or send the bearer
// header. Ruling N8: only Stop cancels. A connection that drops ends this reader, not the run, so `follow` reattaches
// with `?after=` the number of events already folded, and a reload does the same from the persisted answer.
//
// The request is a closed schema (RunRequest, built in ./run.ts): no base URL and no key, ever. Keys live with the
// binary (AI-08). Reading the stream and the reattach loop are in ./run.ts, which has no browser in it.
import type { AskCommand, RunRequest, TurnContext } from "./types.gen.ts";
import { isContext } from "../ask.ts";
import { authHeaders, RequestError, OFFLINE } from "./client.ts";
import { expire, setUp } from "./session.ts";

const runsRoute = (ws: string) => `/api/v1/w/${encodeURIComponent(ws)}/ask/runs`;

async function reject(res: Response): Promise<never> {
  if (res.status === 401) expire();
  const e = (await res.json().catch(() => null))?.error;
  throw e ? new RequestError(e.code, e.what, e.why, e.try ?? e.action ?? "", res.status)
    : new RequestError("internal", `the server answered ${res.status}`, "the response wasn't the API's error shape", "retry, then check the server log", res.status);
}

async function call(route: string, init: RequestInit): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(route, { credentials: "omit", cache: "no-store", referrerPolicy: "no-referrer", ...init });
  } catch (e) {
    if ((e as Error).name === "AbortError") throw e;
    setUp(false);
    throw OFFLINE;
  }
  setUp(true);
  if (!res.ok) await reject(res);
  return res;
}

const stream = { Accept: "text/event-stream" };

/** Starts a run. The response is its event stream, from the first event. */
export const startRun = (ws: string, req: RunRequest, signal: AbortSignal) =>
  call(runsRoute(ws), {
    method: "POST", signal,
    headers: { ...authHeaders(), ...stream, "X-Cartograph": "1", "Content-Type": "application/json" },
    body: JSON.stringify(req),
  });

/** Reattaches to a run, from the event after the `after`th. */
export const attachRun = (ws: string, id: string, after: number, signal: AbortSignal) =>
  call(`${runsRoute(ws)}/${encodeURIComponent(id)}/events?after=${after}`, { headers: { ...authHeaders(), ...stream }, signal });

/** Stop. A run already gone is stopped as far as the person cares. */
export async function stopRun(ws: string, id: string): Promise<void> {
  try {
    await call(`${runsRoute(ws)}/${encodeURIComponent(id)}`, { method: "DELETE", headers: { ...authHeaders(), "X-Cartograph": "1" } });
  } catch (e) {
    if (!(e instanceof RequestError) || e.status !== 404) throw e;
  }
}

/** One finished turn's retrieval context (AI-17): fetched when the inspector opens, never kept in a thread. */
export async function loadContext(ws: string, turnId: string, signal?: AbortSignal): Promise<TurnContext> {
  const res = await call(`/api/v1/w/${encodeURIComponent(ws)}/ask/turns/${encodeURIComponent(turnId)}/context`, { headers: authHeaders(), signal });
  const body = await res.json().catch(() => null);
  if (!isContext(body?.data)) throw new RequestError("internal", "the context wasn't in the API's shape", "the server and the app disagree on its fields", "update the app and the binary together", 200);
  return body.data;
}

/** The "/" commands, from the same list the CLI uses. */
export async function loadCommands(ws: string): Promise<AskCommand[]> {
  const res = await call(`/api/v1/w/${encodeURIComponent(ws)}/ask/commands`, { headers: authHeaders() });
  const body = await res.json().catch(() => null);
  const rows: unknown = body?.data;
  return Array.isArray(rows)
    ? rows.filter((r): r is AskCommand => typeof r?.name === "string" && typeof r?.summary === "string")
    : [];
}
