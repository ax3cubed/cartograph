"use client";

import { useEffect, useRef, useState } from "react";
import { ChevronLeft } from "lucide-react";
import { evidenceRows, OUTCOME_TEXT, turnIdOf, type Answer, type Context } from "@/lib/ask";
import { loadContext } from "@/lib/api/ask";
import { fmtDay } from "./format";
import { fmtNum } from "@/lib/date";
import "./ask.css";

/** Findings drawn before "Show all": a context can be 400 KB, and most of it is below the fold. */
const FIRST_BLOCKS = 100;

/**
 * Every tool call of the run, the evidence rows each returned and what became of them. The tool calls come from the
 * run's events; the context the model was given, and each row's outcome, are fetched from the stored turn when this
 * opens (AI-17) and dropped when it closes, so no turn in a thread list carries them. Until it arrives, or for a turn
 * that has none stored, the table shows what the events carried. All text here is repository text from the server
 * and is rendered as text nodes only: no HTML, no markdown, no links.
 */
export default function Inspector({ answer, onClose }: { answer: Answer; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => { ref.current?.showModal(); }, []);

  const [ctx, setCtx] = useState<Context | null>(null);
  const [state, setState] = useState<"loading" | "ready" | "none">("loading");
  const [all, setAll] = useState(false);
  const turn = turnIdOf(answer);
  useEffect(() => {
    if (!turn) { setState("none"); return; }
    const c = new AbortController();
    loadContext(answer.ws, turn, c.signal).then((x) => { setCtx(x); setState("ready"); }, (e) => { if (!c.signal.aborted && (e as Error).name !== "AbortError") setState("none"); });
    return () => c.abort();
  }, [answer.ws, turn]);

  const rows = evidenceRows(answer, ctx);
  const hasScore = rows.some((r) => r.score !== null);
  const findings = ctx?.blocks.filter((b) => b.handle !== null) ?? [];
  const question = ctx?.blocks.find((b) => b.handle === null);
  const leftOut = ctx ? ctx.left_out : answer.leftOut;
  const nodes = answer.handles.filter((h) => h.kind === "node").length;
  const links = answer.handles.filter((h) => h.kind === "link").length;

  return (
    <dialog ref={ref} className="ask-insp" aria-labelledby="ask-insp-h" onClose={onClose}>
      <div className="ask-insp-in">
        <div className="ask-insp-top">
          <div>
            <span className="ask-k">Retrieval inspector · how this answer was built</span>
            <h1 id="ask-insp-h">{answer.q}</h1>
            <div className="ask-meta">
              <span className="ask-chip acc">Plan: {answer.plan ?? "none"}</span>
              <span className="ask-chip">As of {fmtDay(answer.asOf)}</span>
              {answer.by && <span className="ask-chip">{answer.by}</span>}
              {answer.ms !== undefined && <span className="ask-chip">{fmtNum(answer.ms)} ms</span>}
            </div>
          </div>
          <button type="button" className="btn" onClick={() => ref.current?.close()}><ChevronLeft size={14} aria-hidden /> Back to the answer</button>
        </div>

        <div className="ask-grid">
          <section className="ask-sec" aria-labelledby="ask-i-steps">
            <h2 id="ask-i-steps">Steps</h2>
            {answer.steps.map((s, i) => <div key={i} className="ask-step"><span>{i + 1}</span><span>{s}</span></div>)}
            <div className="ask-step"><span>{answer.steps.length + 1}</span><span><b>Found</b> {nodes} nodes and {links} links across {answer.tools.length} tool call{answer.tools.length === 1 ? "" : "s"}.</span></div>
            {answer.budget && <div className="ask-step"><span>{answer.steps.length + 2}</span><span><b>Assembled</b> about {fmtNum(answer.budget.used)} of {fmtNum(answer.budget.limit)} tokens (an estimate). {answer.leftOut ?? 0} nodes left out.
              <progress className="ask-bar" max={answer.budget.limit} value={Math.min(answer.budget.used, answer.budget.limit)} aria-label="Estimated tokens against the budget" />
              {answer.usage && <span className="ask-mono" style={{ display: "block" }}>Provider reported {fmtNum(answer.usage.input)} in, {fmtNum(answer.usage.output)} out, {fmtNum(answer.usage.cachedRead)} cache read, {fmtNum(answer.usage.cacheWrite)} cache write · {answer.usage.local ? "local" : answer.usage.costUsd !== undefined ? `$${answer.usage.costUsd.toFixed(4)}` : "no price set"}</span>}
            </span></div>}
          </section>

          <section className="ask-sec" aria-labelledby="ask-i-tools">
            <h2 id="ask-i-tools">Tool calls</h2>
            {answer.tools.length === 0 && <p className="ask-text">No tool returned rows for this question.</p>}
            <table className="ask-tab">
              <thead><tr><th className="ask-k">Tool</th><th className="ask-k">Arguments</th><th className="ask-k">Rows</th><th className="ask-k">By</th></tr></thead>
              <tbody>
                {answer.tools.map((t) => (
                  <tr key={t.callId}>
                    <td className="ask-mono">{t.tool}</td>
                    <td className="ask-mono" style={{ overflowWrap: "anywhere" }}>{t.args}</td>
                    <td className="ask-mono">{t.rows ?? ""}</td>
                    <td>{t.by}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>

          <section className="ask-sec" aria-labelledby="ask-i-ctx">
            <h2 id="ask-i-ctx">Evidence</h2>
            <table className="ask-tab">
              <thead><tr><th className="ask-k">Handle</th><th className="ask-k">Row</th><th className="ask-k">Reached by</th>{hasScore && <th className="ask-k">Score</th>}<th className="ask-k">Outcome</th></tr></thead>
              <tbody>
                {rows.map((h) => (
                  <tr key={h.handle}>
                    <td className="ask-mono">[{h.handle}]</td>
                    <td className="l" title={`${h.kind}: ${h.label}`}>{h.label}</td>
                    <td>{h.reachedBy}</td>
                    {hasScore && <td className="ask-mono">{h.score === null ? "" : h.score.toFixed(4)}</td>}
                    <td><span className={`ask-chip ${h.outcome === "cited" ? "ok" : h.outcome === "dropped" ? "warn" : ""}`}>{OUTCOME_TEXT[h.outcome]}</span></td>
                  </tr>
                ))}
              </tbody>
            </table>
            {leftOut !== undefined && <p className="ask-text" style={{ margin: 0, color: "var(--muted)" }}>{leftOut} nodes left out of this answer.</p>}
          </section>

          <section className="ask-sec" aria-labelledby="ask-i-prompt">
            <h2 id="ask-i-prompt">What the model was given</h2>
            {state === "loading" && <p className="ask-text" role="status">Loading the context…</p>}
            {state === "none" && <p className="ask-text">The context of this turn isn&apos;t stored: it is still running, or was forgotten.</p>}
            {ctx && ctx.system === "" && <p className="ask-text">No model ran for this turn, so no prompt was built.</p>}
            {ctx && ctx.system !== "" && <>
              <p className="ask-mono" style={{ margin: 0 }}>
                {fmtNum(ctx.tokens.estimated)} of {fmtNum(ctx.budget)} tokens estimated{ctx.tokens.reported != null ? `, ${fmtNum(ctx.tokens.reported)} reported` : ""} · {ctx.ultra ? "Ultra" : "standard"} · tools: {ctx.tools.map((t) => t.name).join(", ")}
                {ctx.seeds.length > 0 && ` · seeds: ${ctx.seeds.map((h) => `[${h}]`).join(" ")}`}
              </p>
              <details>
                <summary className="ask-k">System prompt</summary>
                <pre className="ask-mono" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{ctx.system}</pre>
              </details>
              <details>
                <summary className="ask-k">Findings as sent ({findings.length})</summary>
                <ol style={{ margin: 0, paddingLeft: 20 }}>
                  {(all ? findings : findings.slice(0, FIRST_BLOCKS)).map((b) => (
                    <li key={b.handle} className="ask-mono" style={{ overflowWrap: "anywhere" }}>[{b.handle}] {b.text} <span style={{ color: "var(--muted)" }}>~{fmtNum(b.tokens)} tokens</span></li>
                  ))}
                </ol>
                {!all && findings.length > FIRST_BLOCKS && <button type="button" className="btn" onClick={() => setAll(true)}>Show all {findings.length}</button>}
                {question && <p className="ask-mono" style={{ overflowWrap: "anywhere" }}>Question: {question.text}</p>}
              </details>
            </>}
            {ctx && ctx.removed && ctx.removed.length > 0 && (
              <details>
                <summary className="ask-k">Removed from the answer ({ctx.removed.length})</summary>
                <ol style={{ margin: 0, paddingLeft: 20 }}>
                  {ctx.removed.map((r, i) => <li key={i} className="ask-mono" style={{ overflowWrap: "anywhere" }}>{r.text} <span style={{ color: "var(--muted)" }}>{r.why}</span></li>)}
                </ol>
              </details>
            )}
          </section>
        </div>
      </div>
    </dialog>
  );
}
