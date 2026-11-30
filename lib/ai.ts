// What the app remembers about Ask's model choice: which provider and model the picker shows, the effort tier and the
// ultra switch. Retrieval, prompts, wording and citation checks are the binary's (AI-05: crates/cartograph-server/src/ask).
// Nothing in here holds a key or a base URL: keys live in the keychain behind the binary and endpoints in its provider
// registry (AI-07 to AI-10), so the browser neither sends nor stores either.

export const EFFORTS = ["low", "medium", "high", "xhigh", "max"] as const;
export const MAX_MODELS = 6; // rows in the composer picker

export interface AiSettings {
  models: string[]; // model ids shown in the picker
  model: string; // selected id
  tier: number; // index into EFFORTS
  ultra: boolean; // a bigger retrieval budget (decision G8), not the whole map
  provider: string; // a built-in provider id, or "custom" for a custom endpoint
}

/** Built-in providers the composer's picker offers, with the host each one is. Display only: the binary owns the URL. */
export const PROVIDER_HOSTS: Record<string, string> = {
  anthropic: "api.anthropic.com",
  openai: "api.openai.com",
  google: "generativelanguage.googleapis.com",
  xai: "api.x.ai",
};
export const PROVIDER_NAMES: Record<string, string> = { anthropic: "Claude", openai: "OpenAI", google: "Gemini", xai: "Grok" };

export const DEFAULT_AI: AiSettings = { models: [], model: "claude-sonnet-5-5", tier: 1, ultra: false, provider: "anthropic" };

const KEY = "cartograph.ask.picker"; // a choice of model, not a secret
export function loadAi(): AiSettings {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return {
      models: Array.isArray(s.models) ? s.models.filter((m: unknown): m is string => typeof m === "string").slice(0, MAX_MODELS) : [],
      model: typeof s.model === "string" && s.model ? s.model : DEFAULT_AI.model,
      tier: Number.isInteger(s.tier) && s.tier >= 0 && s.tier < EFFORTS.length ? s.tier : DEFAULT_AI.tier,
      ultra: s.ultra === true,
      provider: typeof s.provider === "string" && s.provider ? s.provider : DEFAULT_AI.provider,
    };
  } catch { return DEFAULT_AI; }
}
export function saveAi(s: AiSettings) {
  try { localStorage.setItem(KEY, JSON.stringify(s)); } catch { /* storage unavailable */ }
}

/** Short label for a model id: "anthropic/claude-opus-5-5" → "claude-opus-5-5". */
export const modelName = (id: string) => id.split("/").pop()!.replace(/:latest$/, "");
