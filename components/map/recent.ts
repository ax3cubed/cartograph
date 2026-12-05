// The 30-day highlight (DESIGN.md link encoding): a link that appeared in the 30 days up to the date shown is lit
// as new. A link carries the sequence number of the commit that added it; the commit list maps that to a date.
// Pure, so `pnpm check` runs it (recent.check.ts).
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
