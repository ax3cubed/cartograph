"use client";

import { tintCss, hueText, type DomainMap } from "./domains";
import "./map.css";

const Line = ({ cls, w = 28 }: { cls: string; w?: number }) => (
  <svg width={w} height="12" aria-hidden><line className={`map-ln ${cls}`} x1="0" y1="6" x2={w} y2="6" />{cls === "fixed" && <rect className="map-dia" x="9" y="1" width="9" height="9" rx="1.5" transform="rotate(45 14 6)" />}</svg>
);

/** Board 00: link encoding and the domain colours. Confidence is line style; time is colour. */
export default function Legend({ compare, recent = false, weak, weakCount, onWeak, dm }: { compare: boolean; recent?: boolean; weak: boolean; weakCount: number; onWeak: (v: boolean) => void; dm: DomainMap }) {
  return (
    <details className="map-legend">
      <summary>Legend</summary>
      <div role="group" aria-label="Link style">
        <span><Line cls="exact" />Exact</span>
        <span><Line cls="likely" />Likely</span>
        <span><Line cls="guessed" />Guessed</span>
        <span><Line cls="fixed" />Overridden</span>
        <span><Line cls="cross" />Cross-service</span>
        <span><Line cls="bundle" w={28} />Bundle of links, width by count</span>
        {compare ? (<>
          <span><Line cls="cmp-added" />Added</span>
          <span><Line cls="cmp-removed" />Removed</span>
          <span><Line cls="cmp-changed" />Changed</span>
        </>) : recent ? (<>
          <span><Line cls="lg-added" />Added in the last 30 days</span>
          <span><Line cls="is-gone" />Removed in the last 30 days</span>
        </>) : null}
      </div>
      {dm.domains.length > 0 && (
        <div className="map-doms" role="group" aria-label="Domains">
          {dm.domains.map((d) => <span key={d.id}><i style={{ background: tintCss(d.tint) }} aria-hidden /><b style={{ color: hueText(tintCss(d.tint)) }}>{d.id}</b></span>)}
        </div>
      )}
      <label className="map-weak">
        <input type="checkbox" checked={weak} onChange={(e) => onWeak(e.target.checked)} />
        Show weak links (below 0.30) · {weakCount}
      </label>
    </details>
  );
}
