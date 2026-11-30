"use client";

import { useEffect, useState } from "react";
import { ClaudeIcon, GeminiIcon, GrokIcon, OpenAIIcon } from "@/components/ui/model-picker";
import { DEFAULT_AI, PROVIDER_HOSTS, PROVIDER_NAMES, loadAi, saveAi, type AiSettings } from "@/lib/ai";
import { Chip, SettingsPage, useFlash } from "./ui";
import "./models.css";

const MARK: Record<string, (p: { className?: string }) => React.ReactNode> = { anthropic: ClaudeIcon, openai: OpenAIIcon, google: GeminiIcon, xai: GrokIcon };
const BUILTIN = Object.keys(PROVIDER_HOSTS);

/**
 * Which service Ask would use. The browser holds no key and no endpoint (AI-05): both belong to the binary, which saves
 * keys in the keychain and reads endpoints from its provider registry (AI-07 to AI-10). Until those settings are here, a
 * run has no model and answers come from the map alone.
 */
export default function Models() {
  const [ai, setAi] = useState<AiSettings>(DEFAULT_AI);
  const [saved, flash] = useFlash();
  useEffect(() => setAi(loadAi()), []);
  const use = (provider: string) => { const next = { ...ai, provider }; saveAi(next); setAi(next); flash(); };

  return (
    <SettingsPage title="Models" saves="app" saved={saved}
      intro={<>Choose the AI service that words Ask&apos;s answers. No model is set up yet, so answers come from the map alone and nothing leaves this machine.</>}>
      <div className="set-grid set-md-grid">
        <section className="set-sec" aria-labelledby="set-md-p">
          <h2 id="set-md-p">Services</h2>
          <p className="set-note">Ask uses one service at a time. Cartograph keeps API keys in your system keychain, never in this browser. Saving a key and choosing a custom endpoint come with the provider settings.</p>
          <ul className="set-md-provs">
            {BUILTIN.map((id) => {
              const M = MARK[id];
              return (
                <li key={id}>
                  <span className="set-md-ic" aria-hidden>{M ? <M className="set-md-mark" /> : null}</span>
                  <span><b>{PROVIDER_NAMES[id] ?? id}</b><small>{PROVIDER_HOSTS[id]}</small></span>
                  <span className="set-md-chips">
                    <Chip tone="off">No key</Chip>
                    {ai.provider === id && <Chip tone="acc">Chosen for Ask</Chip>}
                  </span>
                  <span className="set-actions">
                    {ai.provider !== id && <button type="button" className="set-btn is-sm" aria-label={`Choose for Ask: ${PROVIDER_NAMES[id] ?? id}`} onClick={() => use(id)}>Choose for Ask</button>}
                  </span>
                </li>
              );
            })}
          </ul>
        </section>
      </div>
    </SettingsPage>
  );
}
