"use client";

import { useSyncExternalStore } from "react";
import { blank, type Answer, type Ref } from "@/lib/ask";
import { attachRun, startRun, stopRun } from "@/lib/api/ask";
import { follow, runRequest } from "@/lib/api/run";
import { isLive } from "@/lib/api/session";

/**
 * One chat, three places to show it: docked in the map's sidebar, floating over any route, or the /ask page.
 * The thread, the draft and the stream live here, outside React, so a question asked in one place keeps
 * streaming and carries on in the others. Threads and placement persist to localStorage (until the history moves
 * into ask.db, AI-06), each answer with the run it is following, so a reload reattaches to it (ruling N8); the
 * draft and the stream do not.
 *
 * The answers come from the binary's run API (lib/api/ask.ts). Nothing here retrieves, plans, words or checks:
 * a turn is its run's events folded (lib/ask.ts).
 */

/** Where the panel lives off the /ask page. The page itself is a route, not a mode. */
export type AskMode = "docked" | "floating";
/** The floating panel: open, minimised to the launcher, or closed until Ask is pressed again. */
export type FloatState = "open" | "min" | "closed";

export interface ChatTurn { id: string; a: Answer; at: number }
export interface Thread { id: string; title: string; turns: ChatTurn[]; at: number }

interface State {
  threads: Thread[]; // newest first
  active: string | null; // null: a new chat
  mode: AskMode;
  float: FloatState;
  returnTo: string | null; // where the page's "floating" goes back to
  draft: string;
  refs: Ref[];
  live: string | null; // the turn streaming now
}

const KEY = "cartograph:ask";
const MAX_THREADS = 30;
/** "Now" off the map, where there is no timeline. */
export const LATEST = Date.now();

const EMPTY: State = { threads: [], active: null, mode: "docked", float: "open", returnTo: null, draft: "", refs: [], live: null };
let state: State = EMPTY;
let loaded = false;
const subs = new Set<() => void>();

/** A saved thread, minus turns saved before answers were run in the binary: their shape is gone. */
function keep(t: Thread | null): Thread | null {
  if (!t || !Array.isArray(t.turns)) return null;
  const turns = t.turns.filter((x) => x && Array.isArray(x.a?.sentences) && typeof x.a.ws === "string");
  return turns.length ? { ...t, turns } : null;
}

function load() {
  loaded = true;
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<State> | null;
    if (!v) return;
    state = {
      ...state,
      threads: Array.isArray(v.threads) ? v.threads.map(keep).filter((t): t is Thread => !!t) : [],
      active: typeof v.active === "string" ? v.active : null,
      mode: v.mode === "floating" ? "floating" : "docked",
      float: v.float === "min" || v.float === "closed" ? v.float : "open",
      returnTo: typeof v.returnTo === "string" ? v.returnTo : null,
    };
  } catch { /* storage unavailable or unreadable */ }
}

let saveTimer: ReturnType<typeof setTimeout> | undefined;
function persist() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    let threads = state.threads.slice(0, MAX_THREADS);
    const { active, mode, float, returnTo } = state;
    // a full quota drops the oldest chats rather than losing the save
    while (true) {
      try { localStorage.setItem(KEY, JSON.stringify({ threads, active, mode, float, returnTo })); return; }
      catch { if (!threads.length) return; threads = threads.slice(0, -1); }
    }
  }, 300);
}

function set(patch: Partial<State>, save = true) {
  state = { ...state, ...patch };
  if (save) persist();
  subs.forEach((f) => f());
}

const get = () => { if (!loaded && typeof window !== "undefined") load(); return state; };
const subscribe = (f: () => void) => { subs.add(f); return () => { subs.delete(f); }; };

export function useAsk(): State {
  return useSyncExternalStore(subscribe, get, () => EMPTY);
}

export const askStore = {
  get,
  setMode: (mode: AskMode) => set({ mode, ...(mode === "floating" ? { float: "open" as const } : {}) }),
  setFloat: (float: FloatState) => set({ float }),
  setReturnTo: (returnTo: string | null) => set({ returnTo }),
  setDraft: (draft: string, refs: Ref[] = get().refs) => set({ draft, refs }, false),
  newChat: () => { stop(); set({ active: null, draft: "", refs: [] }); },
  openThread: (id: string) => set({ active: id }),
  deleteThread: (id: string) => {
    if (get().live && get().active === id) stop();
    set({ threads: get().threads.filter((t) => t.id !== id), active: get().active === id ? null : get().active });
  },
};

export const activeThread = (s: State) => s.threads.find((t) => t.id === s.active) ?? null;
export const findTurn = (turnId: string) => {
  for (const th of get().threads) { const x = th.turns.find((t) => t.id === turnId); if (x) return { thread: th, turn: x }; }
  return null;
};

function patchTurn(threadId: string, turnId: string, a: Answer) {
  set({ threads: get().threads.map((th) => (th.id !== threadId ? th : { ...th, turns: th.turns.map((x) => (x.id === turnId ? { ...x, a } : x)) })) });
}

// stopLater: Stop came before the run had an id; the reader keeps going only until the id arrives, then DELETEs it.
let ctl: { c: AbortController; turn: string; stopLater?: boolean } | null = null;

/** Stop: tells the server to end the run, drops the connection, and keeps what has arrived. */
export function stop() {
  const cur = ctl;
  ctl = null;
  if (!cur) return;
  const found = findTurn(cur.turn);
  const a = found?.turn.a;
  if (a?.run) {
    stopRun(a.ws, a.run.id).catch(() => { /* the run ends on its own limits */ });
    cur.c.abort();
  } else {
    // No run id yet: dropping the connection now would leave the run going on the server (N8: only Stop cancels).
    cur.stopLater = true;
  }
  if (found && a?.status === "running") patchTurn(found.thread.id, cur.turn, { ...a, status: "stopped", tail: undefined });
  if (get().live) set({ live: null }, false);
}

/** Reads one turn's run to its end: a new run, or the run's events from where the answer left off. */
async function drive(threadId: string, turnId: string, onShow?: (a: Answer) => void) {
  const first = findTurn(turnId)?.turn.a;
  if (!first) return;
  const c = new AbortController();
  const me: { c: AbortController; turn: string; stopLater?: boolean } = { c, turn: turnId };
  ctl = me;
  set({ live: turnId }, false);
  const show = (a: Answer) => {
    if (c.signal.aborted) return;
    if (me.stopLater) {
      if (a.run) { stopRun(a.ws, a.run.id).catch(() => { /* the run ends on its own limits */ }); c.abort(); }
      return;
    }
    patchTurn(threadId, turnId, a); onShow?.(a);
  };
  try {
    await follow(
      first,
      (a, signal) => (a.run ? attachRun(a.ws, a.run.id, a.run.after, signal) : startRun(a.ws, runRequest(a.q, a.req), signal)),
      show, c.signal,
    );
  } finally {
    if (ctl?.c === c) { ctl = null; set({ live: null }, false); }
    persist();
  }
}

/**
 * Asks in the active thread, starting one if needed: POSTs the run and folds its events into the turn. `text` is the
 * composer's text as typed, "/" command included (the server parses it); `opts.ids` are the nodes picked with "@";
 * `opts.at` is a date to ask about. `onShow` hears every version of the answer, so the map can light its evidence.
 */
export async function run(text: string, ws: string | undefined, opts: { ids?: string[]; at?: number; ultra?: boolean } = {}, onShow?: (a: Answer) => void) {
  const q = text.trim();
  if (!q) return;
  stop();
  const now = Date.now();
  const req = { mentions: opts.ids, ultra: opts.ultra, at: opts.at ? new Date(opts.at).toISOString().replace(/\.\d+Z$/, "Z") : undefined };
  const live = isLive() && !!ws;
  const first: Answer = live
    ? { ...blank(q, opts.at ?? now, ws), req }
    : { ...blank(q, opts.at ?? now, ws ?? ""), status: "failed", notice: "Ask needs the local Cartograph server. Start it with cartograph open and use the address it prints." };
  const turn: ChatTurn = { id: `s${now.toString(36)}`, a: first, at: now };

  const s = get();
  let th = activeThread(s);
  if (!th) th = { id: `c${now.toString(36)}`, title: q.slice(0, 90), turns: [], at: now };
  const tid = th.id;
  const next = { ...th, turns: [...th.turns, turn], at: now };
  set({ threads: [next, ...s.threads.filter((x) => x.id !== tid)], active: tid, draft: "", refs: [] });
  onShow?.(first);
  if (live) await drive(tid, turn.id, onShow);
}

/**
 * After a reload: reattach to the answer that was still running, from the event after the last one it folded (ruling N8).
 * A run the server no longer has ends as an answer that says so. Called once the session is known to be live.
 */
let resumed = false;
export function resume(onShow?: (a: Answer) => void) {
  if (resumed || !isLive()) return;
  resumed = true;
  const open = get().threads
    .flatMap((th) => th.turns.filter((x) => x.a.status === "running").map((x) => ({ th, x })))
    .sort((p, q) => q.x.at - p.x.at);
  // Only the newest has a reader to show it. A turn that never got its run id has nothing to reattach to.
  const [head, ...rest] = open;
  for (const { th, x } of head && head.x.a.run ? rest : open) {
    patchTurn(th.id, x.id, { ...x.a, status: "failed", notice: "This answer was interrupted when the page closed. Ask again." });
  }
  if (head?.x.a.run) void drive(head.th.id, head.x.id, onShow);
}

/** Puts the cursor in whichever composer is showing, once it has rendered. */
export const focusComposer = () => requestAnimationFrame(() => requestAnimationFrame(() => document.getElementById("ask-input")?.focus()));
