// AI-10: the move of keys out of localStorage["cartograph:ai"]. Run: pnpm check
import assert from "node:assert/strict";
import { findLegacyKeys, LEGACY_KEY, migrateLegacyKeys } from "./aiMigrate.ts";

const store = (v?: string) => {
  const m = new Map<string, string>(v === undefined ? [] : [[LEGACY_KEY, v]]);
  return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, x: string) => void m.set(k, x), m };
};
const fake = "not-a-real-key";

assert.equal(findLegacyKeys(null), null);
assert.equal(findLegacyKeys("{"), null);
assert.equal(findLegacyKeys('{"provider":"openai","model":"m"}'), null);

const s = store(JSON.stringify({ provider: "openai", model: "gpt", tier: 2, apiKey: fake, keys: { anthropic: fake, xai: fake } }));
const sent: unknown[] = [];
const r = await migrateLegacyKeys(s, async (b) => { sent.push(b); return { saved: ["anthropic", "openai"], skipped: ["xai"] }; });
assert.deepEqual(sent, [{ keys: [{ provider: "anthropic", key: fake }, { provider: "xai", key: fake }, { provider: "openai", key: fake }] }]);
assert.deepEqual(r, { found: ["anthropic", "xai", "openai"], saved: ["anthropic", "openai"], skipped: ["xai"] });
// no key field is left, the rest of the entry is
assert.deepEqual(JSON.parse(s.m.get(LEGACY_KEY)!), { provider: "openai", model: "gpt", tier: 2 });
assert.ok(!s.m.get(LEGACY_KEY)!.includes(fake));
// a second run finds nothing and posts nothing
assert.equal(await migrateLegacyKeys(s, async () => { throw new Error("posted"); }), null);

// a failed post leaves the entry for the next load
const t = store(JSON.stringify({ apiKey: fake }));
await assert.rejects(migrateLegacyKeys(t, async () => { throw new Error("offline"); }));
assert.ok(t.m.get(LEGACY_KEY)!.includes(fake));

// empty key fields are dropped without a request
const u = store(JSON.stringify({ apiKey: "", keys: {} }));
assert.deepEqual(await migrateLegacyKeys(u, async () => { throw new Error("posted"); }), { found: [], saved: [], skipped: [] });
assert.equal(u.m.get(LEGACY_KEY), "{}");
