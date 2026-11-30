// Run: pnpm check
import assert from "node:assert/strict";
import { LINKS, dayMs, isActive, metrics, recentChange } from "./workspace.ts";

const shortcut = LINKS.find((l) => l.from.endsWith("routes/products.ts") && l.to.endsWith("postgres.py"))!;
assert.equal(isActive(shortcut, dayMs("2026-05-01")), true, "active before removal");
assert.equal(isActive(shortcut, dayMs("2026-06-02")), false, "gone on removal day");
assert.equal(recentChange(shortcut, dayMs("2026-06-20")), "removed");
assert.equal(recentChange(shortcut, dayMs("2026-08-20")), null);

assert.equal(metrics("notify", dayMs("2025-01-01")).links, 0, "nothing before first commit");
const shared = metrics("shared", dayMs("2026-11-07"));
assert.ok(shared.fanIn > 10 && shared.fanOut === 0, "shared libs are depended on, depend on nothing outside");
console.log("workspace ok", shared);

// ask engine: the TypeScript one, now only the oracle for the Rust engine (scripts/export-ask-golden.ts)
import { ask, mentions } from "../scripts/ask-engine.ts";
const now = dayMs("2026-11-07");
const text = (a: ReturnType<typeof ask>) => a.lines.map((l) => l.map((p) => (typeof p === "string" ? p : "node" in p ? `[${p.node.split("/").pop()}]` : `#${p.commit}`)).join("")).join("\n  ");
assert.deepEqual(mentions("how does checkout reach stripeAdapter?"), ["gateway/routes/checkout.ts", "billing/payments/stripeAdapter.ts"]);
for (const q of ["What breaks if I change schema.ts?", "How does checkout reach stripeAdapter?", "What changed in billing since June?", "What does auth-service do?", "hello"]) {
  const a = ask(q, now);
  console.log(`\n> ${q}\n${a.title}\n  ${text(a)}`);
}
assert.ok(ask("What breaks if I change schema.ts?", now).nodes.length > 3);

// demo data reconciles
import { getFreshness, getOwners, getRepos, getWorkspaces, search } from "./source.ts";
import { NODES, COMMITS } from "./workspace.ts";
import { chipText } from "./model.ts";
const ws = getWorkspaces()[0];
assert.equal(ws.files, NODES.filter((n) => n.kind === "file").length, "workspace summary counts the files in the graph");
assert.equal(ws.repos, getRepos().length);
assert.equal(getRepos().reduce((n, r) => n + r.commits, 0), COMMITS.length, "every commit belongs to one repo");
assert.equal(getOwners().reduce((n, o) => n + o.nodes, 0), ws.files, "every file has an owner");
assert.equal(getFreshness().behind, getRepos().reduce((n, r) => n + r.behind, 0), "freshness sums the repos");
assert.equal(chipText({ level: "likely", score: 0.62, evidence: [] }), "Likely · 0.62");
assert.ok(LINKS.some((l) => l.confidence), "some links carry a confidence");
assert.ok(search("checkout").length > 0 && search("zzzz").length === 0);
console.log("demo ok");

// ---- composer: "@" picks and "/" tools ----
import { parseComposer } from "./ask.ts";
{
  const schema = NODES.find((n) => n.name === "schema.ts")!.id;
  const stripe = NODES.find((n) => n.name === "stripeAdapter.ts")!.id;
  const p = parseComposer("/impact @schema.ts ", [{ token: "@schema.ts", id: schema }, { token: "@gone", id: "x" }]);
  assert.equal(p.tool, "impact");
  assert.deepEqual(p.ids, [schema]); // refs whose token was deleted are dropped
  assert.equal(parseComposer("what about a/b", []).tool, undefined); // "/" only counts at the start
  assert.equal(parseComposer("/nope x", []).tool, undefined);

  const t = dayMs("2026-11-07");
  assert.equal(ask("/impact @schema.ts", t, { ids: [schema], tool: "impact" }).plan, "impact");
  assert.equal(ask("/describe @schema.ts", t, { ids: [schema], tool: "describe" }).plan, "describe");
  assert.equal(ask("/changes", t, { tool: "changes" }).plan, "history");
  assert.equal(ask("/path @schema.ts @stripeAdapter.ts", t, { ids: [schema, stripe], tool: "path" }).plan, "path");
  assert.equal(ask("/path @schema.ts", t, { ids: [schema], tool: "path" }).title, "Pick two nodes");
  // a forced tool wins over the wording: this would otherwise read as a history question
  assert.equal(ask("what changed in schema.ts", t, { ids: [schema], tool: "impact" }).plan, "impact");
  console.log("composer ok");
}
