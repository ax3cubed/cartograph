// Colour rule (board 00, decision I8): the six pinned hues mark domains. A service in a domain takes one of three
// tints by fan-in (the busiest gets the base hue), and domains past the sixth fall to steel at 100%, 70% and 45%.
// A domain comes from the service's `domain:` key (override file), else the top folder it sits in, else its
// repository. The tree, the chips, the legend, the SVG map and the WebGL map all read this one module, so a
// service is the same colour everywhere. Pure, so `pnpm check` runs it (domains.check.ts).

export interface ServiceInfo {
  id: string;
  name: string;
  /** The override file's `domain:` key, when there is one. */
  domain?: string | null;
  /** Repository-relative paths the service owns. */
  paths?: string[];
  repo?: string | null;
}

/** How a service is tinted: a token, and one of three steps. Renderers turn it into their own colour format. */
export interface Tint {
  /** `--hue-1` to `--hue-6`, or `--steel`. */
  token: string;
  /** base, lighter or darker for the six hues; for steel, 100%, 70% and 45% opacity. */
  step: 0 | 1 | 2;
  steel: boolean;
}

export interface Domain {
  id: string;
  /** Position by size, which picks the hue. */
  index: number;
  tint: Tint;
  services: string[];
}

export interface DomainMap {
  domains: Domain[];
  /** The domain of a service id; undefined for an id that isn't a service. */
  domainOf: (service: string) => Domain | undefined;
  tintOf: (service: string) => Tint;
  /** Each domain's busiest service: where bundles meet. */
  hub: (domain: string) => string | undefined;
}

export const HUES = 6;
const STEEL: Tint = { token: "--steel", step: 0, steel: true };

/** `domain:` key, else the top folder, else the repository, else "workspace". */
export function domainName(s: ServiceInfo): string {
  const d = s.domain?.trim();
  if (d) return d;
  const p = (s.paths ?? []).find((x) => x && x !== ".");
  const top = p?.split("/").filter(Boolean)[0];
  return top || s.repo?.trim() || "workspace";
}

/** Domains by size (then name), hues by that order, and each service's tint by fan-in inside its domain. */
export function assign(services: ServiceInfo[], fanIn: (id: string) => number = () => 0): DomainMap {
  const by = new Map<string, ServiceInfo[]>();
  for (const s of services) {
    const d = domainName(s);
    (by.get(d) ?? by.set(d, []).get(d)!).push(s);
  }
  const order = [...by.keys()].sort((a, b) => by.get(b)!.length - by.get(a)!.length || (a < b ? -1 : 1));
  const tints = new Map<string, Tint>();
  const owner = new Map<string, Domain>();
  const hubs = new Map<string, string>();
  const domains = order.map((id, index) => {
    const ranked = [...by.get(id)!].sort((a, b) => fanIn(b.id) - fanIn(a.id) || (a.id < b.id ? -1 : 1));
    const steel = index >= HUES;
    const token = steel ? "--steel" : `--hue-${index + 1}`;
    ranked.forEach((s, rank) => tints.set(s.id, { token, steel, step: Math.min(rank, 2) as 0 | 1 | 2 }));
    hubs.set(id, ranked[0].id);
    const d: Domain = { id, index, tint: { token, steel, step: 0 }, services: ranked.map((s) => s.id) };
    for (const s of ranked) owner.set(s.id, d);
    return d;
  });
  return { domains, domainOf: (s) => owner.get(s), tintOf: (s) => tints.get(s) ?? STEEL, hub: (d) => hubs.get(d) };
}

/** A tint as a CSS colour, for SVG fills and chips. */
export function tintCss(t: Tint): string {
  const base = `var(${t.token})`;
  if (t.steel) return t.step === 0 ? base : `color-mix(in oklab, ${base} ${t.step === 1 ? 70 : 45}%, transparent)`;
  return t.step === 0 ? base : t.step === 1 ? `color-mix(in oklab, ${base}, white 35%)` : `color-mix(in oklab, ${base}, black 25%)`;
}

/** A tint over an `rgb(r, g, b)` base, for sigma, which takes colours and not var(). Same maths as tintCss. */
export function tintRgb(rgb: string, t: Tint): string {
  const m = /(\d+(?:\.\d+)?)[ ,]+(\d+(?:\.\d+)?)[ ,]+(\d+(?:\.\d+)?)/.exec(rgb);
  if (!m) return rgb;
  const c = [+m[1], +m[2], +m[3]];
  const mix = (to: number, k: number) => c.map((v) => Math.round(v + (to - v) * k));
  if (t.steel) return t.step === 0 ? rgb : `rgba(${c.join(",")},${t.step === 1 ? 0.7 : 0.45})`;
  if (t.step === 0) return rgb;
  return `rgb(${(t.step === 1 ? mix(255, 0.35) : mix(0, 0.25)).join(",")})`;
}

/** Text set in a hue stays readable in light mode. */
export const hueText = (css: string) => `color-mix(in oklab, ${css}, black var(--hue-dim))`;
