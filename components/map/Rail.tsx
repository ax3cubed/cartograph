"use client";

// The left rail (board 03's tree): domains, their services, modules and files, each with the links that touch it and
// the change since 90 days earlier. A row selects, opens the node menu, and scopes the map (everything else dims).
import { useMemo, useRef, useState } from "react";
import { ChevronRight, ChevronsLeft, ChevronsRight, ListFilter, Star } from "lucide-react";
import { useRoving } from "../sidebar/useRoving";
import { isMenuKey, longPress, onMenuEvent, type MenuTarget } from "./NodeMenu";
import { tintCss, type DomainMap } from "./domains";
import { shortName, type MNode, type Model } from "./graphModel";
import { Delta } from "./Delta";
import type { Pt } from "./graphLayout";
import "./map.css";

export const DOMAIN_PREFIX = "domain:";
const FILE_ROWS = 120; // a module with more files than this lists the first rows, then says how many more

interface Row { id: string; label: string; kind: MNode["kind"] | "domain"; color: string; kids: Row[]; more?: number; count: number; was: number; sub?: string }

export default function Rail({ model: m, dm, now, then, scopeId, pinned, open, onToggle, onPick, onMenu }: {
  model: Model; dm: DomainMap;
  now: Map<string, number>; then?: Map<string, number>;
  scopeId: string | null; pinned: Set<string>; open: boolean; onToggle: () => void;
  onPick: (id: string) => void; onMenu: (t: MenuTarget, at: Pt | null, from: Element) => void;
}) {
  const [q, setQ] = useState("");
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const treeRef = useRef<HTMLDivElement>(null);
  const rove = useRoving(treeRef, ".row-main", '.row-main[aria-selected="true"]');
  const services = useMemo(() => m.nodes.filter((n) => n.kind === "service" && n.files > 0), [m]);
  const count = (id: string) => now.get(id) ?? 0, was = (id: string) => then?.get(id) ?? 0;

  const rows = useMemo(() => {
    const tint = (n: MNode) => (n.service ? tintCss(dm.tintOf(n.service)) : "var(--steel)");
    const node = (n: MNode, depth: number): Row => {
      const kids = (m.kids.get(n.id) ?? []).map((id) => m.byId.get(id)!).filter((c) => c.kind !== "workspace" && (c.kind === "file" ? true : c.files > 0));
      const files = kids.filter((c) => c.kind === "file");
      const shown = [...kids.filter((c) => c.kind !== "file"), ...files.slice(0, FILE_ROWS)];
      return { id: n.id, label: shortName(n), kind: n.kind, color: tint(n), count: count(n.id), was: was(n.id), more: files.length > FILE_ROWS ? files.length - FILE_ROWS : undefined,
        kids: depth > 5 ? [] : shown.map((c) => node(c, depth + 1)) };
    };
    const svc = (id: string) => node(m.byId.get(id)!, 0);
    const out: Row[] = [];
    for (const d of dm.domains) {
      const own = d.services.filter((s) => services.some((x) => x.id === s));
      if (own.length === 0) continue;
      // a domain of one service would only repeat it, so the service stands alone
      if (own.length === 1) { out.push(svc(own[0])); continue; }
      const kids = own.map(svc);
      out.push({ id: DOMAIN_PREFIX + d.id, label: d.id, kind: "domain", color: tintCss(d.tint), kids, count: kids.reduce((a, k) => a + k.count, 0), was: kids.reduce((a, k) => a + k.was, 0), sub: `${own.length} svc` });
    }
    // services the domain map doesn't know yet still show
    const seen = new Set(dm.domains.flatMap((d) => d.services));
    for (const s of services) if (!seen.has(s.id)) out.push(svc(s.id));
    return out;
    // count and was read the maps the memo is keyed on
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [m, dm, services, now, then]);

  const f = q.trim().toLowerCase();
  const matches = (r: Row): boolean => !f || r.label.toLowerCase().includes(f) || r.kids.some(matches);
  const toggle = (id: string) => setExpanded((x) => { const n = new Set(x); if (n.has(id)) n.delete(id); else n.add(id); return n; });
  const parents = useMemo(() => {
    const out = new Map<string, string>();
    const walk = (r: Row) => r.kids.forEach((k) => { out.set(k.id, r.id); walk(k); });
    rows.forEach(walk);
    return out;
  }, [rows]);
  const openMenu = (el: HTMLElement, at: Pt | null) => { const id = el.dataset.id!; if (!id.startsWith(DOMAIN_PREFIX)) onMenu({ type: "node", id }, at, el); };

  const treeKey = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const el = e.target as HTMLElement;
    if (!el.matches(".row-main")) return;
    const id = el.dataset.id!;
    if (isMenuKey(e)) { e.preventDefault(); return openMenu(el, null); }
    const hasKids = el.hasAttribute("aria-expanded"), isOpen = el.getAttribute("aria-expanded") === "true";
    if (e.key === "ArrowRight" && hasKids) { e.preventDefault(); return isOpen ? rove.move(el, 1) : toggle(id); }
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (hasKids && isOpen) return toggle(id);
      const pid = parents.get(id);
      const target = pid ? treeRef.current?.querySelector(`.row-main[data-id="${CSS.escape(pid)}"]`) : null;
      if (target) rove.move(target, 0);
      return;
    }
    rove.onKey(e, { ArrowDown: 1, ArrowUp: -1 });
  };

  const renderRow = (r: Row, depth: number) => {
    if (!matches(r)) return null;
    const isOpen = expanded.has(r.id) || (!!f && r.kids.some(matches));
    const hasKids = r.kids.length > 0 || !!r.more;
    const pin = pinned.has(r.id);
    return (
      <div key={r.id} className={`tree d${Math.min(depth, 2)}`} role="none">
        <div className={`row ${scopeId === r.id ? "is-selected" : ""} ${pin ? "is-pinned" : ""}`} style={{ ["--c" as string]: r.color }}>
          {hasKids ? (
            <button type="button" className="twist" tabIndex={-1} aria-hidden aria-expanded={isOpen} aria-label={`${isOpen ? "Collapse" : "Expand"} ${r.label}`} onClick={() => toggle(r.id)}>
              <ChevronRight size={14} />
            </button>
          ) : <span className="twist" />}
          <button type="button" className="row-main" role="treeitem" tabIndex={-1} data-id={r.id} aria-level={depth + 1}
            aria-expanded={hasKids ? isOpen : undefined} aria-selected={scopeId === r.id} aria-haspopup={r.kind === "domain" ? undefined : "menu"}
            onClick={() => onPick(r.id)}>
            <i className={r.kind === "file" ? "ring" : "dot"} aria-hidden />
            <span className="row-name">{r.label}{r.sub && <span className="mono" style={{ marginLeft: 8, fontSize: 11, color: "var(--muted)" }}>{r.sub}</span>}</span>
            {pin && <><Star className="map-pinmark" size={12} aria-hidden /><span className="map-sr">, pinned</span></>}
            <span className="num" title="Links that touch it">{r.count}</span>
            <Delta v={r.count - r.was} />
          </button>
        </div>
        {isOpen && r.kids.map((k) => renderRow(k, depth + 1))}
        {isOpen && r.more && <p className="map-rail-more">{r.more} more files. Filter to find one.</p>}
      </div>
    );
  };

  return (
    <nav className={`rail lm-rail ${open ? "is-open" : "is-collapsed"}`} aria-label="Workspace tree">
      <div className="rail-head">
        {open && (
          <label className="map-filter">
            <ListFilter size={14} aria-hidden />
            <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={`Filter ${services.length} service${services.length === 1 ? "" : "s"}`} aria-label={`Filter ${services.length} services`} />
          </label>
        )}
        <button type="button" className="rail-toggle" onClick={onToggle} aria-expanded={open} aria-keyshortcuts="["
          aria-label={open ? "Collapse the tree" : "Expand the tree"} title={open ? "Collapse the tree ([)" : "Expand the tree ([)"}>
          {open ? <ChevronsLeft size={16} aria-hidden /> : <ChevronsRight size={16} aria-hidden />}
        </button>
      </div>
      {open && (
        <div className="rail-tree" role="tree" aria-label="Services" ref={treeRef} onKeyDown={treeKey} onFocus={rove.onFocus}
          onContextMenu={(e) => { const el = (e.target as Element).closest<HTMLElement>(".row-main"); if (el) onMenuEvent(e, (at) => openMenu(el, at)); }}
          onPointerDown={(e) => { const el = (e.target as Element).closest<HTMLElement>(".row-main"); if (el) longPress(e, (at) => openMenu(el, at)); }}>
          {rows.map((r) => renderRow(r, 0))}
          {rows.length === 0 && <p className="map-rail-more">No services at this date.</p>}
        </div>
      )}
    </nav>
  );
}
