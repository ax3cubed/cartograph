// Board 00's colour rule, held to by `pnpm check`: six hues by domain size, three tints by fan-in, steel past six.
import assert from "node:assert/strict";
import { assign, domainName, tintCss, tintRgb } from "./domains.ts";

const svc = (id: string, domain?: string, paths: string[] = [id]) => ({ id, name: id, domain, paths });

// a domain comes from the key, else the top folder, else the repository
assert.equal(domainName(svc("a", "money")), "money");
assert.equal(domainName({ id: "b", name: "b", paths: ["services/billing"] }), "services");
assert.equal(domainName({ id: "c", name: "c", paths: ["."], repo: "ledger" }), "ledger");
assert.equal(domainName({ id: "d", name: "d" }), "workspace");

// domains by size then name; the busiest service of a domain takes the base hue, then lighter, then darker
const fan: Record<string, number> = { a1: 1, a2: 9, a3: 5, b1: 2 };
const m = assign([svc("a1", "alpha"), svc("a2", "alpha"), svc("a3", "alpha"), svc("b1", "beta")], (id) => fan[id] ?? 0);
assert.deepEqual(m.domains.map((d) => d.id), ["alpha", "beta"]);
assert.deepEqual(m.domains[0].services, ["a2", "a3", "a1"]);
assert.equal(m.tintOf("a2").step, 0);
assert.equal(m.tintOf("a3").step, 1);
assert.equal(m.tintOf("a1").step, 2);
assert.equal(m.tintOf("a2").token, "--hue-1");
assert.equal(m.tintOf("b1").token, "--hue-2");
assert.equal(m.hub("alpha"), "a2");
assert.equal(m.domainOf("b1")?.id, "beta");
assert.equal(m.tintOf("nope").token, "--steel");

// past six domains the hue is steel, at 100%, 70% and 45%
const many = assign(Array.from({ length: 8 }, (_, i) => svc(`s${i}`, `d${i}`)));
assert.equal(many.tintOf("s5").token, "--hue-6");
assert.equal(many.tintOf("s6").token, "--steel");
assert.ok(many.tintOf("s7").steel);
const steel = assign([...Array.from({ length: 6 }, (_, i) => svc(`x${i}`, `a${i}`)), svc("y1", "z"), svc("y2", "z"), svc("y3", "z")]);
// the biggest domain is first, so "z" (3 services) took --hue-1 and one of the single-service domains is steel
assert.equal(steel.domains[0].id, "z");
assert.equal(steel.domains.at(-1)!.tint.steel, true);
assert.equal(tintCss({ token: "--steel", steel: true, step: 1 }), "color-mix(in oklab, var(--steel) 70%, transparent)");
assert.equal(tintCss({ token: "--hue-1", steel: false, step: 0 }), "var(--hue-1)");
assert.match(tintCss({ token: "--hue-3", steel: false, step: 2 }), /black 25%/);

// the WebGL map mixes the same way over an rgb base
assert.equal(tintRgb("rgb(100, 100, 100)", { token: "--hue-1", steel: false, step: 0 }), "rgb(100, 100, 100)");
assert.equal(tintRgb("rgb(100, 100, 100)", { token: "--hue-1", steel: false, step: 2 }), "rgb(75,75,75)");
assert.equal(tintRgb("rgb(100, 100, 100)", { token: "--hue-1", steel: false, step: 1 }), "rgb(154,154,154)");
assert.equal(tintRgb("rgb(100, 100, 100)", { token: "--steel", steel: true, step: 2 }), "rgba(100,100,100,0.45)");
console.log("domains.check: ok");
