"use client";

// The right-hand panel's two map-wide faces (board 03). With nothing selected: the workspace's own figures and its
// busiest services. With a line selected: the links in it, each opening the link inspector. A selected node shows
// Details (FE-10). Names and paths are text only.
import { useState } from "react";
import { ChevronLeft } from "lucide-react";
import type { GraphSlice, NodeDetail } from "@/lib/api";
import { useWsRead } from "@/lib/api/live";
import { fmtNum } from "@/lib/date";
import { tintCss, type DomainMap } from "./domains";
import { kindsText, levelOf, shortName, type MEdge, type Model } from "./graphModel";
import { Delta } from "./Delta";
import LinkInspector from "./LinkInspector";
import "./map.css";

const initials = (name: string) => name.replace(/[^A-Za-z0-9]+/g, " ").trim().split(" ").map((w) => w[0]).slice(0, 2).join("").toUpperCase() || "WS";
const DAY = 86_400_000;

/** Nothing selected: the workspace's figures against 90 days earlier, and its busiest services by fan-in. */
export function WorkspacePanel({ ws, name, at, t, model: m, dm, busiest, services, onPick }: {
  ws: string; name: string; at: string; t: number;
  model: Model; dm: DomainMap;
  /** Service ids by fan-in, busiest first, with the figure. */
  busiest: { id: string; fanin: number }[];
  services: number;
  onPick: (id: string) => void;
}) {
  const now = useWsRead<NodeDetail>(ws, "nodes/workspace", { at: at || "now" }).data?.metrics;
  const before = useWsRead<NodeDetail>(ws, "nodes/workspace", { at: new Date(t - 90 * DAY).toISOString() }).data?.metrics;
  const D = (a?: number, b?: number) => (a === undefined || b === undefined ? null : <Delta v={a - b} />);
  return (
    <section className="lm-wp" aria-label={`Details for ${name}`}>
      <div className="lm-wp-head">
        <span className="lm-wp-badge" aria-hidden>{initials(name)}</span>
        <span><b>{name}</b><span>{services} service{services === 1 ? "" : "s"} in {dm.domains.length} domain{dm.domains.length === 1 ? "" : "s"}</span></span>
      </div>
      <dl className="lm-wp-kpis">
        <div><dd>{now ? fmtNum(now.links) : "·"}</dd><dt>Links {D(now?.links, before?.links)}</dt></div>
        <div><dd>{now ? fmtNum(now.cross) : "·"}</dd><dt>Cross-service {D(now?.cross, before?.cross)}</dt></div>
        <div><dd>{now ? fmtNum(now.churn) : "·"}</dd><dt>Churn 90d {D(now?.churn, before?.churn)}</dt></div>
      </dl>
      <div className="lm-wp-h"><h3>Busiest services</h3><span>by fan-in</span></div>
      {busiest.length === 0 ? <p className="lm-none">No links between services at this date.</p> : (
        <ol className="lm-wp-rank">
          {busiest.map((b, i) => {
            const n = m.byId.get(b.id);
            return n && (
              <li key={b.id}>
                <span className="idx">{i + 1}</span>
                <i style={{ background: tintCss(dm.tintOf(b.id)) }} aria-hidden />
                <button type="button" onClick={() => onPick(b.id)}>{shortName(n)}</button>
                <b>{fmtNum(b.fanin)}</b>
              </li>
            );
          })}
        </ol>
      )}
      <div className="lm-wp-note">
        <b>Domain bundles</b>
        <span>At service level, links between two domains draw as one line, and its width grows with the number of links. Zoom past 60% to split bundles into service links.</span>
      </div>
    </section>
  );
}

const CAP = 200;

/** A line on the map: the links in it. One link goes straight to its inspector; several are listed, each with a Why. */
export function EdgePanel({ ws, at, edge, slice, model: m, name, dateOf, onClose, onOpenId }: {
  ws: string; at: string; edge: MEdge; slice: GraphSlice; model: Model;
  name: (nodeId: string) => string;
  dateOf: (sha: string) => string | undefined;
  onClose: () => void; onOpenId: (nodeId: string) => void;
}) {
  const [pick, setPick] = useState<number | null>(edge.ids.length === 1 ? edge.ids[0] : null);
  const title = edge.bundle ? `${edge.bundle.fromDomain} → ${edge.bundle.toDomain}` : `${shortName(m.byId.get(edge.from)!)} → ${shortName(m.byId.get(edge.to)!)}`;
  if (pick !== null) {
    return <LinkInspector ws={ws} id={slice.links.id[pick]} at={at} name={name} dateOf={dateOf} onBack={() => (edge.ids.length === 1 ? onClose() : setPick(null))} onOpen={onOpenId} />;
  }
  return (
    <section className="map-insp" aria-label="Links in this line">
      <button type="button" className="panel-back btn" onClick={onClose}><ChevronLeft size={14} aria-hidden /> Back</button>
      <div className="map-insp-head"><h2>{title}</h2></div>
      <p className="map-sub">{edge.count} link{edge.count === 1 ? "" : "s"} · {kindsText(edge.kinds)}{levelOf(edge.best) !== "exact" ? ` · ${levelOf(edge.best)} at best` : ""}{edge.fixed ? " · overridden" : ""}</p>
      <ul className="map-list">
        {edge.ids.slice(0, CAP).map((j) => (
          <li key={slice.links.id[j]}>
            <button type="button" onClick={() => setPick(j)} aria-label={`Why: ${name(slice.nodes.id[slice.links.from[j]])} to ${name(slice.nodes.id[slice.links.to[j]])}`}>
              <span className="map-path">{slice.nodes.name[slice.links.from[j]]} → {slice.nodes.name[slice.links.to[j]]}</span>
              <span className="map-chip is-kind">{slice.links.kind[j]}</span>
              <span className="map-chip">{levelOf(slice.links.score[j])}</span>
            </button>
          </li>
        ))}
      </ul>
      {edge.ids.length > CAP && <p className="lm-none">{edge.ids.length - CAP} more. Narrow the map to see them.</p>}
    </section>
  );
}
