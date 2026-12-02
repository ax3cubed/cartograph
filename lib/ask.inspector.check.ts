// AI-17: the retrieval inspector reads the stored context. The fixture is the server's own golden for
// GET …/ask/turns/{id}/context (crates/cartograph-server/src/ask/inspect/snapshots), so a field renamed on one
// side fails here. The repo has no DOM test framework (the checks are plain node), so this covers what the
// Inspector component is built from (the shape guard and the rows) and scans its source for the rules it must keep.
// Run: pnpm check
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { blank, evidenceRows, isContext, OUTCOME_TEXT, turnIdOf, type Context } from "./ask.ts";

const golden = readFileSync(new URL("../crates/cartograph-server/src/ask/inspect/snapshots/cartograph_server__ask__inspect__tests__with_a_model.snap", import.meta.url), "utf8");
const ctx: unknown = JSON.parse(golden.split(/^---$/m)[2]);

assert.ok(isContext(ctx), "the server's golden has the shape the app reads");
const c = ctx as Context;
assert.equal(isContext({ ...c, tokens: undefined }), false);
assert.equal(isContext(null), false);

// The nonce is never in what is shown; the tags say NONCE.
const text = JSON.stringify(c);
assert.ok(!/data-[0-9a-f]{32}/.test(text) && !/nonce: [0-9a-f]{32}/.test(text));
assert.ok(c.blocks.some((b) => b.text.startsWith("<data-NONCE>")));
assert.ok(c.system.includes("prompt_version="), "the system prompt is shown");

// The rows come from the stored context, with the server's outcomes, not from the answer.
const a = blank("What breaks if I change schema.ts?", 0, "northwind");
const rows = evidenceRows(a, c);
assert.equal(rows.length, c.handles.length);
assert.deepEqual(rows.filter((r) => r.outcome === "cited").map((r) => r.handle), ["e1", "e2", "e13"]);
assert.equal(rows[0].reachedBy, "impact");
assert.ok(rows.every((r) => r.outcome in OUTCOME_TEXT));

// Without a stored context the table falls back to what the run's events carried.
const live = {
  ...a,
  tools: [{ callId: "c1", tool: "impact" as const, args: "{}", by: "engine" as const, handles: ["e1"] }],
  sentences: [{ text: "x [e1].", cites: ["e1"], p: 0, supported: true }],
  handles: [{ handle: "e1", kind: "node" as const, id: "n23", label: "schema.ts", from: 0, to: null }],
};
assert.deepEqual(evidenceRows(live, null), [{ handle: "e1", kind: "node", label: "schema.ts", reachedBy: "impact", outcome: "cited", score: null }]);

// A turn id is the run's id and `-t1`; an answer with no run has none to ask for.
assert.equal(turnIdOf({ ...a, run: { id: "r7-abc", after: 3 } }), "r7-abc-t1");
assert.equal(turnIdOf(a), null);

// Repository text is rendered as text nodes only, and the context is fetched on open, not kept in the turn.
const src = readFileSync(new URL("../components/ask/Inspector.tsx", import.meta.url), "utf8");
assert.ok(!/dangerouslySetInnerHTML|innerHTML|<a\s|href=/.test(src), "no HTML, no links");
assert.ok(/loadContext\(/.test(src) && /useEffect/.test(src), "fetched when the inspector opens");
assert.ok(!/answer\.context/.test(src));

console.log("inspector checks passed");
