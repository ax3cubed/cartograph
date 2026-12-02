// FE-22: the pure half of the keyboard dispatcher. No React and no storage, so `pnpm check` can run it.
import type { Shortcut } from "./settings";

export interface KeyLike { key: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }

const NAMES: Record<string, string> = { Escape: "Esc", Enter: "↵", " ": "Space", ArrowLeft: "←", ArrowRight: "→", ArrowUp: "↑", ArrowDown: "↓", "-": "−" };

/** The chord a key event makes, in the same notation as the keymap: ["⌘", "K"]. Null for a bare modifier. */
export function chordOf(e: KeyLike): string[] | null {
  if (["Meta", "Control", "Alt", "Shift"].includes(e.key)) return null;
  const k = NAMES[e.key] ?? (e.key.length === 1 ? e.key.toUpperCase() : e.key);
  const printable = e.key.length === 1 && !/[a-z0-9]/i.test(e.key); // shift is already in "?" or "+"
  return [e.metaKey && "⌘", e.ctrlKey && "Ctrl", e.altKey && "⌥", e.shiftKey && !printable && "⇧", k].filter(Boolean) as string[];
}

/** Focus in a field: typing, so no shortcut may fire (FE-22 security). */
export function isTyping(t: EventTarget | null): boolean {
  const el = t as { tagName?: string; isContentEditable?: boolean; getAttribute?: (n: string) => string | null } | null;
  if (!el?.tagName) return false;
  return !!el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) || /^(true|plaintext-only|)$/.test(el.getAttribute?.("contenteditable") ?? "no");
}

export interface Hit { id: string; /** the key that matched, which tells the members of a set apart: "←", "2", "+" */ key: string }

/**
 * The shortcut an event is, or null. A `set` row (arrows, 1 2 3, + −) matches any one of its keys on its own.
 * ⌘ also matches Ctrl, so a chord means the same on every platform.
 */
export function matchKey(keymap: readonly Shortcut[], e: KeyLike): Hit | null {
  const chord = chordOf(e);
  if (!chord) return null;
  const forms = [chord.join(" ")];
  if (e.ctrlKey && !e.metaKey) forms.push(chord.map((c) => (c === "Ctrl" ? "⌘" : c)).join(" "));
  for (const s of keymap) {
    const hit = forms.find((f) => (s.set ? s.keys.includes(f) : f === s.keys.join(" ")));
    if (hit) return { id: s.id, key: hit };
  }
  return null;
}
