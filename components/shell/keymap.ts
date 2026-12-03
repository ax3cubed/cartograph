"use client";

// FE-22: the one keymap in memory and the one way a shortcut reaches the part of the app it belongs to.
// <Shortcuts> (the dispatcher) turns a key event into an action id; parts listen with `useAction`.
import { useEffect, useRef } from "react";
import { loadKeymap, KEYMAP_EVENT, type Shortcut } from "@/lib/settings";
import { matchKey, type Hit, type KeyLike } from "@/lib/keys";

/** Window event carrying a fired shortcut: `detail` is `{ id, key }`. */
export const ACTION_EVENT = "cartograph:action";

let keymap: Shortcut[] | null = null;
/** The keymap with the person's changes applied, read once and refreshed when Settings (or another tab) changes it. */
export function getKeymap(): Shortcut[] {
  if (typeof window === "undefined") return loadKeymap();
  if (!keymap) {
    keymap = loadKeymap();
    const refresh = () => { keymap = loadKeymap(); window.dispatchEvent(new Event(KEYMAP_CHANGED)); };
    window.addEventListener(KEYMAP_EVENT, refresh);
    window.addEventListener("storage", (e) => { if (e.key === null || e.key.includes("cartograph:keys")) refresh(); });
  }
  return keymap;
}
/** Fired after `getKeymap` has re-read, so the help list can redraw. */
export const KEYMAP_CHANGED = "cartograph:keymap-changed";

/** What a key event is under the current keymap. Parts that handle keys on one element (the map walk) ask here too. */
export const actionOf = (e: KeyLike): Hit | null => matchKey(getKeymap(), e);

export const fire = (hit: Hit) => window.dispatchEvent(new CustomEvent<Hit>(ACTION_EVENT, { detail: hit }));

/** Run `fn` when shortcut `id` fires. */
export function useAction(id: string, fn: (hit: Hit) => void) {
  const f = useRef(fn);
  f.current = fn;
  useEffect(() => {
    const on = (e: Event) => { const h = (e as CustomEvent<Hit>).detail; if (h.id === id) f.current(h); };
    window.addEventListener(ACTION_EVENT, on);
    return () => window.removeEventListener(ACTION_EVENT, on);
  }, [id]);
}
