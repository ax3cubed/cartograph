// The 30-day highlight (DESIGN.md link encoding): a link that appeared in the 30 days up to the date shown is lit
// as new (lime), and a link live at the window's start but gone at the date ghosts (coral). A link carries the
// sequence number of the commit that added it; the commit list maps that to a date. Pure, so `pnpm check` runs it
// (glModes.check.ts).
import type { GraphSlice } from "../../lib/api/types.gen.ts";

export const DAY_MS = 86_400_000;
export const RECENT_DAYS = 30;

/** Commits as `{ seq, ms }`, in any order. */
export interface SeqTime { seq: number; ms: number }

/** The time of the commit at or before `seq`, or undefined before the first. */
export function seqClock(commits: SeqTime[]): (seq: number) => number | undefined {
  const c = [...commits].sort((a, b) => a.seq - b.seq);
  return (seq) => {
    let lo = 0, hi = c.length - 1, at = -1;
    while (lo <= hi) { const mid = (lo + hi) >> 1; if (c[mid].seq <= seq) { at = mid; lo = mid + 1; } else hi = mid - 1; }
    return at < 0 ? undefined : c[at].ms;
  };
}

/** For each link of `s`: added in the `days` up to `t` (ms). A link with no added_seq (below 0) is not recent. */
export function recentLinks(s: GraphSlice, clock: (seq: number) => number | undefined, t: number, days = RECENT_DAYS): boolean[] {
  return s.links.added_seq.map((q) => {
    if (q < 0) return false;
    const ms = clock(q);
    return ms !== undefined && ms <= t && t - ms < days * DAY_MS;
  });
}

/** The `at` of the window's start: the last commit at or before `t - days`, or undefined when history starts later. */
export function windowStart(commits: { sha: string; ms: number }[], t: number, days = RECENT_DAYS): string | undefined {
  const ms = t - days * DAY_MS;
  let at: string | undefined;
  for (const c of commits) if (c.ms <= ms) at = c.sha; else break;
  return at;
}

/**
 * The other half of the highlight (DESIGN.md: removed links ghost coral): the links live at the window's start
 * (`then`) that are gone at the date shown (`now`), as a slice over `now`'s nodes, so it rolls up and is placed as
 * `now` is. Ids are stable across dates (rolled-up ones are made of their ends). A link whose end is gone too has
 * nothing on the map to join, so it is left out; one removed and added again inside the window is live, not gone.
 */
export function goneLinks(then: GraphSlice, now: GraphSlice): GraphSlice {
  const live = new Set(now.links.id);
  const col = new Map(now.nodes.id.map((id, i) => [id, i]));
  const links: GraphSlice["links"] = { id: [], from: [], to: [], kind: [], level: [], score: [], corrected: [], weight: [], added_seq: [], removed_seq: [] };
  for (let j = 0; j < then.links.id.length; j++) {
    if (live.has(then.links.id[j])) continue;
    const a = col.get(then.nodes.id[then.links.from[j]]), b = col.get(then.nodes.id[then.links.to[j]]);
    if (a === undefined || b === undefined) continue;
    links.id.push(then.links.id[j]); links.from.push(a); links.to.push(b);
    links.kind.push(then.links.kind[j]); links.level.push(then.links.level[j]); links.score.push(then.links.score[j]);
    links.corrected.push(then.links.corrected[j]); links.weight.push(then.links.weight[j]);
    links.added_seq.push(then.links.added_seq[j]); links.removed_seq.push(then.links.removed_seq[j]);
  }
  return { ...now, links };
}
