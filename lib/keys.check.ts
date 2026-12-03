// Run: pnpm check
import assert from "node:assert/strict";
import { chordOf, isTyping, matchKey } from "./keys.ts";

const map = [
  { id: "search", group: "", what: "", keys: ["⌘", "K"] },
  { id: "pin", group: "", what: "", keys: ["P"] },
  { id: "help", group: "", what: "", keys: ["?"] },
  { id: "modes", group: "", what: "", keys: ["1", "2", "3"], set: true },
  { id: "zoom", group: "", what: "", keys: ["+", "−"], set: true },
  { id: "move", group: "", what: "", keys: ["←", "→"], set: true },
];
const ev = (key: string, m: Partial<{ metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }> = {}) =>
  ({ key, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...m });

assert.deepEqual(chordOf(ev("Shift", { shiftKey: true })), null);
assert.deepEqual(chordOf(ev("?", { shiftKey: true })), ["?"], "shift is part of ?");
assert.deepEqual(matchKey(map, ev("k", { metaKey: true })), { id: "search", key: "⌘ K" });
assert.deepEqual(matchKey(map, ev("k", { ctrlKey: true })), { id: "search", key: "⌘ K" }, "Ctrl stands in for ⌘");
assert.equal(matchKey(map, ev("k")), null, "K alone is not search");
assert.deepEqual(matchKey(map, ev("p")), { id: "pin", key: "P" });
assert.equal(matchKey(map, ev("P", { shiftKey: true })), null, "Shift P is not P");
assert.equal(matchKey(map, ev("p", { metaKey: true })), null, "⌘ P is not P");
assert.deepEqual(matchKey(map, ev("?", { shiftKey: true })), { id: "help", key: "?" });
assert.deepEqual(matchKey(map, ev("2")), { id: "modes", key: "2" });
assert.deepEqual(matchKey(map, ev("-")), { id: "zoom", key: "−" });
assert.deepEqual(matchKey(map, ev("ArrowLeft")), { id: "move", key: "←" });
// a rebound key matches, and the old one stops
const rebound = map.map((s) => (s.id === "pin" ? { ...s, keys: ["X"] } : s));
assert.deepEqual(matchKey(rebound, ev("x")), { id: "pin", key: "X" });
assert.equal(matchKey(rebound, ev("p")), null);

const el = (tagName: string, extra: object = {}) => ({ tagName, isContentEditable: false, getAttribute: () => null, ...extra }) as unknown as EventTarget;
assert.equal(isTyping(el("INPUT")), true);
assert.equal(isTyping(el("TEXTAREA")), true);
assert.equal(isTyping(el("SELECT")), true);
assert.equal(isTyping(el("DIV", { isContentEditable: true })), true);
assert.equal(isTyping(el("DIV", { getAttribute: () => "true" })), true);
assert.equal(isTyping(el("BUTTON")), false);
assert.equal(isTyping(null), false);
