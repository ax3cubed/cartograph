"use client";

// Board G11 on the index (FE-10, XS-25): a file's symbols from …/nodes/{id}/symbols, each with how many symbols call
// it and how many it calls. Guessed calls are left out of the counts; names and signatures are repo text.
import { Braces } from "lucide-react";
import type { SymbolEntry } from "@/lib/api";
import { useWsRead } from "@/lib/api/live";
import EmptyState from "@/components/shell/EmptyState";
import "./map.css";

export default function SymbolView({ ws, id }: { ws: string; id: string }) {
  const r = useWsRead<SymbolEntry[]>(ws, `nodes/${encodeURIComponent(id)}/symbols`);
  if (!r.data) return r.error ? <p className="lm-none" role="alert">{r.error.what}.</p> : <p className="lm-none" aria-busy="true">Loading symbols…</p>;
  if (!r.data.length) {
    return <EmptyState icon={Braces} title="No symbols" body="This file defines no functions or classes the index reads, or its language isn't one it reads yet (TypeScript, JavaScript, Go and Python)." />;
  }
  return (
    <ul className="map-sym-list" aria-label="Symbols">
      {r.data.map((s) => (
        <li key={s.symbol.id} className="lm-mono" title={s.signature}>
          {s.container ? `${s.container}.` : ""}{s.symbol.name}
          <span className="lm-none"> {s.kind}, line {s.start_line} · {s.callers} {s.callers === 1 ? "caller" : "callers"}, {s.callees} {s.callees === 1 ? "callee" : "callees"}</span>
        </li>
      ))}
    </ul>
  );
}
