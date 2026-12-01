// AI-03: runs the TypeScript engine on the demo workspace and writes what the Rust engine must give on
// the northwind fixture: the plan, the nodes and links as paths (Rust ids are opaque), the title.
//   node --experimental-strip-types scripts/export-ask-golden.ts > crates/cartograph-server/tests/ask_golden.json

import { SUGGESTIONS, ask } from "./ask-engine.ts";
import { LINKS, dayMs, byId } from "../lib/workspace.ts";

// The northwind fixture writes only a TypeScript file's imports, calls and event links to TypeScript files
// as real imports; every other demo link is a comment, so the indexer never sees it (fixtures/gen northwind.rs).
// The oracle is the TypeScript engine on exactly the links the index holds.
const real = (l: (typeof LINKS)[number]) =>
  ["imports", "calls", "event"].includes(l.type) && byId.get(l.from)!.lang === "TS" && byId.get(l.to)!.lang === "TS";
for (let i = LINKS.length - 1; i >= 0; i--) if (!real(LINKS[i])) LINKS.splice(i, 1);

const NOW = dayMs("2026-11-07");
const path = (id: string) => byId.get(id)!.path;
const cases: { name: string; q: string; ids?: string[]; tool?: "impact" | "path" | "describe" | "changes" }[] = [
  ...SUGGESTIONS.map((q) => ({ name: q, q })),
  { name: "/impact", q: "impact", tool: "impact", ids: ["billing/invoices/createInvoice.ts"] },
  { name: "/impact service", q: "impact", tool: "impact", ids: ["auth"] },
  { name: "/path", q: "path", tool: "path", ids: ["gateway/routes/checkout.ts", "billing/payments/stripeAdapter.ts"] },
  { name: "/describe", q: "describe", tool: "describe", ids: ["auth"] },
  { name: "/describe file", q: "describe", tool: "describe", ids: ["billing/invoices/createInvoice.ts"] },
  { name: "/changes", q: "changes since June", tool: "changes", ids: ["billing"] },
  { name: "nothing", q: "what is the weather" },
];
const out = cases.map((c) => {
  const a = ask(c.q, NOW, { ids: c.ids, tool: c.tool });
  return {
    name: c.name,
    q: c.q,
    ids: (c.ids ?? []).map(path),
    tool: c.tool ?? null,
    plan: a.plan,
    title: a.title,
    nodes: [...new Set(a.nodes.map(path))].sort(),
    links: [...new Set(a.links.map((k) => k.split(">").map(path).join(">")))].sort(),
  };
});
console.log(JSON.stringify({ now_ms: NOW, cases: out }, null, 2));
