// AI-10: the one-time move of keys out of the old localStorage entry (G4). No browser or client in here, so
// `pnpm check` runs it (./ai.check.ts). ./ai.ts wires it to the API.
import type { Migrated, MigrateKeys } from "./types.gen.ts";

export const LEGACY_KEY = "cartograph:ai";
export interface Found { keys: { provider: string; key: string }[]; rest: Record<string, unknown> }

/** What the old entry held: `apiKey` (for its `provider`, else Claude) and `keys` by provider id. `rest` is the entry
 *  without those fields. Null when there is nothing to move. */
export function findLegacyKeys(raw: string | null): Found | null {
  let o: unknown;
  try { o = JSON.parse(raw ?? ""); } catch { return null; }
  if (!o || typeof o !== "object" || Array.isArray(o)) return null;
  const { apiKey, keys, ...rest } = o as Record<string, unknown>;
  if (apiKey === undefined && keys === undefined) return null;
  const found: Found["keys"] = [];
  const add = (provider: unknown, key: unknown) => { if (typeof provider === "string" && typeof key === "string" && key) found.push({ provider, key }); };
  if (keys && typeof keys === "object" && !Array.isArray(keys)) for (const [p, k] of Object.entries(keys)) add(p, k);
  add(typeof rest.provider === "string" && rest.provider ? rest.provider : "anthropic", apiKey);
  return { keys: found, rest };
}

export interface MigrationResult { found: string[]; saved: string[]; skipped: string[] }

/** Posts each key found, then rewrites the entry without any key field. The fields go whatever the server said: a key
 *  it couldn't take (an unknown provider, a locked one) is named in `skipped` so the person can enter it again. A
 *  request that failed outright (offline, a bad token) leaves the entry as it was, to try again. */
export async function migrateLegacyKeys(
  storage: Pick<Storage, "getItem" | "setItem">,
  post: (b: MigrateKeys) => Promise<Migrated>,
): Promise<MigrationResult | null> {
  let raw: string | null;
  try { raw = storage.getItem(LEGACY_KEY); } catch { return null; }
  const f = findLegacyKeys(raw);
  if (!f) return null;
  const found = [...new Set(f.keys.map((k) => k.provider))];
  const out = f.keys.length ? await post({ keys: f.keys }) : { saved: [], skipped: [] };
  storage.setItem(LEGACY_KEY, JSON.stringify(f.rest));
  return { found, saved: out.saved, skipped: out.skipped };
}
