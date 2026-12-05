// Run: pnpm check. FE-17: parse(serialise(s)) equals s, and the parser holds up against hostile links (HD-07).
import assert from "node:assert/strict";
import { KINDS, LODS, MODES, MAX_LINK, ROUTES, VIEWS, normalise, parse, parseLink, safeBack, serialise, toLink, type ViewState } from "./viewState.ts";

// a small seeded generator, so a failure replays
let seed = 0x9e3779b9;
const rnd = () => { seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0; return seed / 2 ** 32; };
const int = (n: number) => Math.floor(rnd() * n);
const pick = <T,>(a: readonly T[]) => a[int(a.length)];
const CH = [..."abcXYZ019/._-:~ +&=%#?,;\"'<>\\é日🙂"];
const str = (max: number) => Array.from({ length: 1 + int(max) }, () => pick(CH)).join("");
const hex = () => Array.from({ length: 7 + int(34) }, () => "0123456789abcdef"[int(16)]).join("");
const date = () => `${1970 + int(80)}-${String(1 + int(12)).padStart(2, "0")}-${String(1 + int(28)).padStart(2, "0")}`;

const state = (): ViewState => {
  const s: ViewState = {};
  if (rnd() < 0.7) s.t = date();
  if (rnd() < 0.5) s.lod = pick(LODS);
  if (rnd() < 0.6) s.focus = str(80);
  if (rnd() < 0.3) s.trace = str(80);
  if (rnd() < 0.4) s.commit = hex();
  if (rnd() < 0.4) s.cmp = { a: int(2 ** 40), b: int(2 ** 40) };
  if (rnd() < 0.4) { const k = KINDS.filter(() => rnd() < 0.5); if (k.length && k.length < KINDS.length) s.kinds = k; }
  if (rnd() < 0.4) s.minc = int(101) / 100;
  if (rnd() < 0.5) s.view = pick(VIEWS);
  if (rnd() < 0.4) s.q = str(50);
  if (rnd() < 0.4) s.mode = pick(MODES);
  return s;
};

// property: what is written is what is read
for (let i = 0; i < 3000; i++) {
  const s = state();
  assert.deepEqual(parse(serialise(s)), s, `round trip of ${JSON.stringify(s)}`);
  assert.equal(serialise(parse(serialise(s))), serialise(s), "serialise is stable");
  const link = toLink("north wind/é", pick(ROUTES), s);
  assert.ok(link.length <= MAX_LINK, `link ${link.length} chars`);
  const back = parseLink(link);
  assert.ok(back && back.workspace === "north wind/é", link);
  assert.deepEqual(back.state, s, "a link that fits keeps every field");
}
assert.equal(serialise({}), "v=1");
assert.equal(serialise({ kinds: [...KINDS] }), "v=1", "all kinds is no filter");
assert.equal(serialise({ kinds: ["db", "calls", "calls"] }), "v=1&kinds=calls,db", "a set is sorted and unique");

// a long state still fits: the least important fields go first
const big: ViewState = { t: "2026-01-02", focus: "/é".repeat(120), trace: "日".repeat(200), q: "日".repeat(100), commit: hex() };
const bigLink = toLink("ws", "/", big);
assert.ok(bigLink.length <= MAX_LINK, `big link ${bigLink.length}`);
assert.equal(parseLink(bigLink)!.state.t, "2026-01-02", "the date stays");
assert.equal(parseLink(bigLink)!.state.q, undefined, "the filter text goes first");

// the schema: unknown keys, bad values and long values are dropped
assert.deepEqual(parse("#v=1&evil=1&__proto__=x&lod=planet&t=2026-02-30&commit=zz&minc=7&view=../x&focus=a"), { focus: "a" });
assert.deepEqual(parse("v=2&focus=a"), {}, "a version this build doesn't know");
assert.deepEqual(parse("focus=a&back=/ask"), { focus: "a", back: "/ask" }, "in-app hashes have no version");
assert.deepEqual(parse(`focus=${"a".repeat(257)}&q=${"b".repeat(121)}`), {});
assert.deepEqual(parse("focus=a%00b"), {});
assert.deepEqual(parse("focus=a&focus=b"), { focus: "a" }, "the first of a repeated key");
assert.deepEqual(parse("x".repeat(5000)), {});
assert.deepEqual(parse("t=1969-12-31&cmp=1.zzzzzzzzzzzzz&minc=1.5&kinds=nope,calls"), { kinds: ["calls"] });

// back= keeps its check: a path on this app, never //host or a scheme
for (const ok of ["/", "/ask", "/impact#x"]) assert.equal(safeBack(ok), ok);
for (const bad of ["//evil.example", "/\\evil.example", "https://evil.example", "javascript:alert(1)", "ask", "", "/a\nb"]) assert.equal(safeBack(bad), null, bad);
assert.deepEqual(parse("back=//evil.example"), {});
assert.ok(!toLink("ws", "/", { back: "/ask", focus: "a" }).includes("back"), "a link never carries back");

// links
assert.equal(toLink("northwind", "/", { focus: "a/b" }), "cartograph://northwind/#v=1&focus=a/b");
assert.deepEqual(parseLink("  cartograph://northwind#v=1&lod=file  "), { workspace: "northwind", route: "/", state: { lod: "file" } });
assert.equal(parseLink("cartograph://northwind/impact/#commit=abcdef1")?.route, "/impact");
for (const bad of ["", "northwind", "https://northwind/#v=1", "javascript:alert(1)", "cartograph://", "cartograph:///#v=1", "cartograph://a/../../etc#v=1",
  "cartograph://a/https://evil.example#v=1", "cartograph://a//evil.example#v=1", "cartograph://%E0%A4%A#v=1", `cartograph://${"a".repeat(101)}/`, "cartograph://a%00b/", "cartograph://a/settings", "cartograph://a/RULES#v=1"]) {
  assert.equal(parseLink(bad), null, JSON.stringify(bad));
}

// fuzz: nothing throws, and what comes out always passes the schema again
const alphabet = [..."vtlodfcusrkinmq=&#%./:,;\\ \u0000\ud800‎日🙂abcdef0123456789-_~+?'\"<>"];
const words = ["focus", "trace", "commit", "cmp", "kinds", "minc", "view", "q", "back", "t", "lod", "v=1", "v=2", "cartograph://", "%", "%zz", "//", "..", "__proto__", "constructor"];
for (let i = 0; i < 20000; i++) {
  const parts = Array.from({ length: int(12) }, () => (rnd() < 0.5 ? pick(words) : Array.from({ length: int(30) }, () => pick(alphabet)).join("")));
  const input = parts.join(pick(["", "&", "=", "&", "/"]));
  const s = parse(input);
  assert.deepEqual(normalise(s), s, `schema holds for ${JSON.stringify(input)}`);
  for (const k of Object.keys(s)) assert.ok(["t", "lod", "focus", "trace", "commit", "cmp", "kinds", "minc", "view", "q", "back"].includes(k), k);
  assert.ok(s.focus === undefined || s.focus.length <= 256);
  const l = parseLink(`cartograph://${input}`);
  if (l) { assert.ok(ROUTES.includes(l.route)); assert.deepEqual(normalise(l.state), l.state); }
}
console.log("viewState ok");

// the map's layout mode: optional, so a link written before it parses as before
assert.deepEqual(parse("v=1&t=2026-01-02&mode=ontology"), { t: "2026-01-02", mode: "ontology" });
assert.deepEqual(parse("v=1&t=2026-01-02&view=map"), { t: "2026-01-02", view: "map" }, "an old link has no mode");
assert.deepEqual(parse("v=1&mode=planet"), {}, "an unknown mode is dropped");
assert.equal(serialise({ mode: "network" }), "v=1&mode=network");
assert.equal(parseLink("cartograph://ws/#v=1&lod=file&mode=adaptive")!.state.mode, "adaptive");
assert.equal(parseLink("cartograph://ws/#v=1&lod=file")!.state.mode, undefined);
