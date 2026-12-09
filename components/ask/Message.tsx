"use client";

import { Fragment, useId, useState, type ReactNode } from "react";
import Link from "next/link";
import { CalendarClock, Check, ChevronRight, Copy, MapPin, ScanSearch, X } from "lucide-react";
import { AiMark } from "@/components/brand/AiMark";
import { answerText, keptLine, moreText, paragraphs, removalNotice, type Answer, type Handle } from "@/lib/ask";
import { dayMs } from "@/lib/workspace";
import { fmtDay, isoDay } from "./format";

/** Where a node or an answer opens. On the map these are callbacks; elsewhere they are links to the map. */
export interface Nav {
  onOpen: (id: string) => void;
  /** Off the map: the map URL for a node (`/#focus=<id>&back=…`). */
  hrefFor?: (id: string) => string;
}

/** A node as a link or a button, depending on where the chat is. */
function NodeLink({ id, nav, className, title, children }: { id: string; nav: Nav; className: string; title?: string; children: ReactNode }) {
  return nav.hrefFor
    ? <Link href={nav.hrefFor(id)} className={className} title={title}>{children}</Link>
    : <button type="button" className={className} title={title} onClick={() => nav.onOpen(id)}>{children}</button>;
}

/**
 * A citation. Links to the map come only from here (decision G6), never from the answer's prose. Everything shown is
 * the server's label for the handle, as text. Before the run's `done` brings the handle table, a citation is its
 * bare handle.
 */
function Cite({ handle, h, nav }: { handle: string; h?: Handle; nav: Nav }) {
  if (!h) return <code className="ask-cite">{handle}</code>;
  const icon = <Check size={12} aria-hidden />;
  const title = `${h.label} (${h.kind}, ${h.handle})`;
  if (h.kind === "node") return <NodeLink id={h.id} nav={nav} className="ask-cite" title={title}>{icon}{h.label}</NodeLink>;
  return <code className="ask-cite" title={title}>{icon}{h.label}</code>;
}

function StepMark({ running }: { running: boolean }) {
  return <span className={`ask-step-mark${running ? " is-running" : ""}`} aria-hidden>{running ? <i /> : <Check size={12} />}</span>;
}

/** "How I worked this out": one quiet row that opens to the steps, showing the step in progress while it streams. */
function Steps({ a, working }: { a: Answer; working: boolean }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const rows: { text: string; meta?: string }[] = a.steps.map((text) => ({ text }));
  for (const t of a.tools) rows.push({ text: t.tool, meta: t.rows === undefined ? "running" : `${t.rows} row${t.rows === 1 ? "" : "s"}` });
  // Board G13: the citation check is the last step, with how many sentences it kept.
  const kept = working ? null : keptLine(a);
  if (kept) rows.push({ text: "Checked citations against the index", meta: kept });
  const items = rows.map((r) => (r.meta ? `${r.text}: ${r.meta}` : r.text));
  if (!items.length) return null;
  return (
    <div className="ask-steps">
      <button type="button" className="ask-steps-row" aria-expanded={open} aria-controls={id} onClick={() => setOpen((o) => !o)}>
        <StepMark running={working} />
        <span className="ask-steps-sum">
          <b>{working ? `${items[items.length - 1]}…` : "How I worked this out"}</b>
          <span aria-hidden> · </span>{working ? `step ${items.length}` : `${items.length} steps`}
        </span>
        <ChevronRight size={14} aria-hidden className="ask-steps-chev" />
      </button>
      {open && (
        <ol id={id} className="ask-steps-list">
          {rows.map((r, i) => (
            <li key={i}>
              <StepMark running={working && i === rows.length - 1} />
              <span className="ask-step-text">{r.text}</span>
              {r.meta && <span className="ask-step-meta">{r.meta}</span>}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

const EVIDENCE_SHOWN = 6;

/** The nodes an answer lights on the map, as chips that open them there. A name is the server's label for the node. */
function Evidence({ a, nav }: { a: Answer; nav: Nav }) {
  const ids = [...new Set(a.nodes)];
  if (!ids.length) return null;
  const name = (id: string) => a.handles.find((h) => h.kind === "node" && h.id === id)?.label ?? id.split("/").pop() ?? id;
  return (
    <div className="ask-ev" aria-label="Evidence on the map" role="group">
      <span className="ask-ev-k">Evidence</span>
      {ids.slice(0, EVIDENCE_SHOWN).map((id) => (
        <NodeLink key={id} id={id} nav={nav} className="ref" title="Open on the map">{name(id)}</NodeLink>
      ))}
      {ids.length > EVIDENCE_SHOWN && <span className="ask-ev-more">+{ids.length - EVIDENCE_SHOWN} more</span>}
    </div>
  );
}

/** Copy, re-ask as of another date, show on map, inspect retrieval. */
function Actions({ a, t, lit, onShow, showHref, onInspect, onReask }: {
  a: Answer; t: number; lit: boolean; onShow: () => void; showHref?: string; onInspect: () => void; onReask: (asOf: number) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [dating, setDating] = useState(false);
  const [day, setDay] = useState(isoDay(a.asOf ?? t));
  const dateId = useId();
  const copy = async () => {
    try { await navigator.clipboard.writeText(answerText(a)); setCopied(true); setTimeout(() => setCopied(false), 1600); } catch { /* clipboard blocked */ }
  };
  return (
    <>
      <div className="ask-acts">
        <button type="button" className="ask-act" onClick={copy} aria-live="polite">
          {copied ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />}{copied ? "Copied" : "Copy"}
        </button>
        <button type="button" className="ask-act" aria-expanded={dating} onClick={() => setDating((d) => !d)}>
          <CalendarClock size={14} aria-hidden />As of another date
        </button>
        {a.nodes.length > 0 && (showHref
          ? <Link className="ask-act" href={showHref}><MapPin size={14} aria-hidden />Show on map</Link>
          : <button type="button" className="ask-act" aria-pressed={lit} onClick={onShow}><MapPin size={14} aria-hidden />{lit ? "Shown on map" : "Show on map"}</button>)}
        {a.tools.length > 0 && <button type="button" className="ask-act" onClick={onInspect}><ScanSearch size={14} aria-hidden />Inspect retrieval</button>}
      </div>
      {dating && (
        <form className="ask-reask" onSubmit={(e) => { e.preventDefault(); if (day) { onReask(dayMs(day)); setDating(false); } }}>
          <label htmlFor={dateId}>Ask again as of</label>
          <input id={dateId} type="date" value={day} onChange={(e) => setDay(e.target.value)} />
          <button type="submit" className="ask-small" disabled={!day}>Re-ask</button>
          <button type="button" className="ask-icon" aria-label="Cancel" onClick={() => setDating(false)}><X size={14} aria-hidden /></button>
        </form>
      )}
    </>
  );
}

/** One exchange: the person's compact question, then the answer with its mark, steps, text, evidence and actions. */
export function TurnView({ a, working, lit, t, nav, onShow, showHref, onInspect, onReask }: {
  a: Answer; working: boolean; lit: boolean; t: number; nav: Nav;
  onShow: () => void; showHref?: string; onInspect: () => void; onReask: (asOf: number) => void;
}) {
  const byHandle = new Map(a.handles.map((h) => [h.handle, h]));
  const modelWorded = !!a.by;
  const byline = modelWorded ? `${a.by} · worded from the map's evidence` : working ? "Answering from the map" : "Answered from the map";
  const text = paragraphs(a.sentences);
  const removal = removalNotice(a);
  return (
    <li className={`ask-turn-live${lit ? " is-lit" : ""}`}>
      <p className="ask-q">{a.q}</p>
      <article className="answer ask-msg" aria-busy={working} data-status={a.status}>
        <div className="ask-by">
          <span className="ask-avatar"><AiMark size={16} active={working} /></span>
          <span className="ask-by-name">{byline}</span>
          <span className="ask-chip">As of {fmtDay(a.asOf)}</span>
        </div>
        {a.title && <h3 className="ask-title">{a.title}</h3>}
        <Steps a={a} working={working} />
        {a.notice && <p className="ask-notice" role="status">{a.notice}</p>}
        <div className="answer-body">
          {text.map((p, i) => (
            <p key={i} className="ask-text">
              {p.map((s, j) => (
                <span key={j}>
                  {s.text}
                  {s.cites.map((c) => <Cite key={c} handle={c} h={byHandle.get(c)} nav={nav} />)}{" "}
                </span>
              ))}
            </p>
          ))}
          {working && a.tail && <p className="ask-text">{a.tail}</p>}
        </div>
        {!working && removal && (
          <p className="ask-dropped" role="status">
            <X size={14} aria-hidden />
            <span>
              {removal.head}
              {removal.cites.map((c, i) => (
                <Fragment key={i}> {c.lead} <s>{c.label}</s>, but {c.why}.</Fragment>
              ))}
              {removal.more > 0 && ` ${moreText(removal.more)}`} {removal.tail}
            </span>
          </p>
        )}
        {a.leftOut !== undefined && a.leftOut > 0 && modelWorded && (
          <div className="ask-meta"><span className="ask-chip acc">{a.leftOut} nodes left out</span></div>
        )}
        <Evidence a={a} nav={nav} />
        {a.status === "stopped" && <p className="ask-working">Stopped. This is what had arrived.</p>}
        {working
          ? <p className="ask-working">Still working. Stop keeps what has arrived.</p>
          : <Actions a={a} t={t} lit={lit} onShow={onShow} showHref={showHref} onInspect={onInspect} onReask={onReask} />}
      </article>
    </li>
  );
}
