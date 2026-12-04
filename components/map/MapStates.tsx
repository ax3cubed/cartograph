"use client";

// Board G02 on the index: the map while the index opens, and in place of the map when it can't be read. Every line
// here is a real state of a real read (no invented sizes or counts): a step is done when its data arrived.
import { useEffect, useState } from "react";
import Link from "next/link";
import { Check, Copy, RefreshCw } from "lucide-react";
import type { RequestError } from "@/lib/api/client";
import { copy } from "../shell/IndexStatus";
import "../shell/indexOverlay.css";

export interface OpenSteps { header: boolean; services: boolean; layout: boolean; history: boolean; counts?: { services?: number; files?: number; commits?: number } }

/** The wait is only shown once it is long enough to notice, so a quick open never flashes it. */
export function MapOpening({ name, steps }: { name: string; steps: OpenSteps }) {
  const [late, setLate] = useState(false);
  useEffect(() => { const t = setTimeout(() => setLate(true), 250); return () => clearTimeout(t); }, []);
  const { counts } = steps;
  const rows: { label: string; done: boolean; note?: string }[] = [
    { label: "Read index header", done: steps.header },
    { label: "Load services", done: steps.services, note: steps.services && counts?.services !== undefined ? String(counts.services) : undefined },
    { label: "Lay out the map", done: steps.layout, note: steps.layout && counts?.files !== undefined ? `${counts.files} files` : undefined },
    { label: "Load history", done: steps.history, note: steps.history && counts?.commits !== undefined ? `${counts.commits} commits` : undefined },
  ];
  const now = rows.findIndex((r) => !r.done);
  return (
    <div className="lm-open" aria-busy="true">
      <div className="io-rings" aria-hidden />
      {late && (
        <div className="io-card" role="status" aria-live="polite">
          <div className="io-head"><b>Opening {name || "the index"}</b></div>
          {rows.map((r, i) => (
            <div key={r.label} className={`io-step${i > now && now >= 0 ? " is-wait" : ""}`}>
              {r.done ? <Check size={18} aria-hidden className="io-ok" /> : i === now ? <span className="io-spin" aria-hidden /> : <span className="io-ring" aria-hidden />}
              <span>{r.label}</span><span className="io-n">{r.note ?? ""}</span>
            </div>
          ))}
          <p>The first open stores a layout in the index, so later opens skip this step.</p>
        </div>
      )}
    </div>
  );
}

/** Which of G02's two cards an error is: the index was written by a newer CLI, or it can't be read at all. */
export const failKind = (e: Pick<RequestError, "code" | "what" | "why">) =>
  e.code === "index_unavailable" && /schema|newer|version/i.test(`${e.what} ${e.why}`) ? "schema" : e.code === "index_unavailable" ? "damaged" : e.code === "offline" ? "offline" : "other";

/** In place of the map: the index won't open, what the server said, and the command that fixes it when there is one. */
export function MapFailed({ error, workspace, onRetry }: { error: RequestError; workspace: string; onRetry: () => void }) {
  const kind = failKind(error);
  const cmd = kind === "damaged" ? "cartograph index --rebuild" : null;
  const chip = kind === "schema" ? ["Schema newer than this app", "sh-chip-warn"] : kind === "damaged" ? ["File damaged", "sh-chip-down"] : kind === "offline" ? ["Not running", "sh-chip-down"] : ["Couldn't load the map", "sh-chip-down"];
  return (
    <div className="lm-open" role="alert">
      <div className="io-card io-fail">
        <span className={`sh-chip ${chip[1]}`}>{chip[0]}</span>
        <h2>{kind === "damaged" ? `${workspace || "The index"} can't be read` : error.what}</h2>
        <p>{kind === "damaged" ? `${error.what}. ` : ""}{error.why}. {error.try_}.</p>
        {kind === "schema" && <p>This index was written by a newer Cartograph. Update the app to read it, or open another index.</p>}
        {cmd && <div className="io-code"><code><span aria-hidden>$ </span>{cmd}</code></div>}
        <div className="io-actions">
          {cmd && <button type="button" className="btn primary" aria-label="Copy command" onClick={() => copy(cmd)}><Copy size={14} aria-hidden />Copy command</button>}
          <button type="button" className={cmd ? "btn" : "btn primary"} onClick={onRetry}><RefreshCw size={14} aria-hidden />Try again</button>
          <Link className="btn" href="/welcome">Open another index</Link>
        </div>
      </div>
    </div>
  );
}
