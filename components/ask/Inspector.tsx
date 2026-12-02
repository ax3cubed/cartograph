"use client";

import { useEffect, useRef } from "react";
import { ChevronLeft } from "lucide-react";
import type { Answer } from "@/lib/ask";
import { fmtDay } from "./format";
import { fmtNum } from "@/lib/date";
import "./ask.css";

/**
 * Every tool call of the run, the evidence rows each returned and which of them the answer cites. What is shown
 * is what the run's events carried; the full context sent to a model is fetched when this opens (AI-17), not kept
 * inside every turn. All text here came from the server and is shown as text.
 */
export default function Inspector({ answer, onClose }: { answer: Answer; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => { ref.current?.showModal(); }, []);

  const cited = new Set(answer.sentences.flatMap((s) => s.cites));
  const reachedBy = (handle: string) => answer.tools.find((t) => t.handles.includes(handle))?.tool ?? "";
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
              <thead><tr><th className="ask-k">Handle</th><th className="ask-k">Row</th><th className="ask-k">Reached by</th><th className="ask-k">Outcome</th></tr></thead>
              <tbody>
                {answer.handles.map((h) => (
                  <tr key={h.handle}>
                    <td className="ask-mono">[{h.handle}]</td>
                    <td className="l" title={`${h.kind}: ${h.label}`}>{h.label}</td>
                    <td>{reachedBy(h.handle)}</td>
                    <td><span className={`ask-chip ${cited.has(h.handle) ? "ok" : ""}`}>{cited.has(h.handle) ? "Cited" : "Context"}</span></td>
                  </tr>
                ))}
              </tbody>
            </table>
            {answer.leftOut !== undefined && <p className="ask-text" style={{ margin: 0, color: "var(--muted)" }}>{answer.leftOut} nodes left out of this answer.</p>}
          </section>
        </div>
      </div>
    </dialog>
  );
}
