// FE-17: what the map exports. A PNG from the sigma canvas at 2x, or an SVG from the SVG map when it is small enough
// to be a useful file. Both hold only what is on screen, and the file name is a bare name, never a path.
import type Sigma from "sigma";

/** The SVG map is exported up to this many elements (I1's drawn cap); above it only the PNG is offered. */
export const MAX_SVG_ELEMENTS = 2000;

/** The WebGL map's hand-off: LiveMap holds this object, the map fills `png` in once sigma is up. */
export interface GLExport { png?: () => Promise<Blob> }

/** `cartograph-<workspace>-<day>.<ext>`: letters, digits and dashes only, so it can't carry a path. */
export const fileName = (workspace: string, ext: "png" | "svg", day = new Date().toISOString().slice(0, 10)) => {
  const slug = workspace.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "map";
  return `cartograph-${slug}-${day.replace(/[^0-9-]/g, "").slice(0, 10)}.${ext}`;
};

/** Elements an SVG export would hold; `<title>` tooltips are text on the elements, not drawn ones. */
export const svgElements = (svg: Element) => svg.querySelectorAll("*:not(title)").length;

/** Saves a file through the browser's download, the way any page does: nothing is sent anywhere. */
export function download(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.hidden = true;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/**
 * sigma's canvas at `scale` times its on-screen size. sigma sizes its buffer from devicePixelRatio, so the ratio is
 * raised for one synchronous render, the frame is copied to an offscreen canvas over the page background, and
 * everything is put back before control returns to the browser: on screen nothing changes.
 */
export function renderPng(sigma: Sigma, background: string, scale = 2): Promise<Blob> {
  const { width, height } = sigma.getDimensions();
  const own = Object.getOwnPropertyDescriptor(window, "devicePixelRatio");
  const restore = () => {
    if (own) Object.defineProperty(window, "devicePixelRatio", own); else delete (window as { devicePixelRatio?: number }).devicePixelRatio;
    sigma.resize(true);
    sigma.refresh();
  };
  return new Promise((resolve, reject) => {
    let out: HTMLCanvasElement;
    try {
      Object.defineProperty(window, "devicePixelRatio", { value: scale, configurable: true });
      sigma.resize(true);
      out = document.createElement("canvas");
      out.width = Math.round(width * scale);
      out.height = Math.round(height * scale);
      const ctx = out.getContext("2d");
      if (!ctx) throw new Error("no 2d canvas");
      ctx.fillStyle = background;
      ctx.fillRect(0, 0, out.width, out.height);
      let drawn = false;
      sigma.once("afterRender", () => { ctx.drawImage(sigma.getStageCanvas(), 0, 0, out.width, out.height); drawn = true; });
      sigma.refresh();
      if (!drawn) throw new Error("the map didn't draw");
    } catch (e) {
      restore();
      reject(e);
      return;
    }
    restore();
    out.toBlob((b) => (b ? resolve(b) : reject(new Error("no image"))), "image/png");
  });
}

/** A PNG of an SVG file's drawing at `scale` times its size, for the SVG map (which has no canvas). */
export function pngFromSvg(xml: string, width: number, height: number, scale = 2): Promise<Blob> {
  return new Promise((resolve, reject) => {
    const url = URL.createObjectURL(new Blob([xml], { type: "image/svg+xml" }));
    const img = new Image();
    img.onload = () => {
      const c = document.createElement("canvas");
      c.width = Math.round(width * scale);
      c.height = Math.round(height * scale);
      c.getContext("2d")!.drawImage(img, 0, 0, c.width, c.height);
      URL.revokeObjectURL(url);
      c.toBlob((b) => (b ? resolve(b) : reject(new Error("no image"))), "image/png");
    };
    img.onerror = () => { URL.revokeObjectURL(url); reject(new Error("the map didn't convert")); };
    img.src = url;
  });
}

/** Style properties an SVG element is drawn with. Each is copied as its computed value, so no var() survives. */
const PAINT = ["fill", "fill-opacity", "fill-rule", "stroke", "stroke-width", "stroke-opacity", "stroke-dasharray", "stroke-linecap", "stroke-linejoin",
  "opacity", "paint-order", "font-family", "font-size", "font-weight", "font-style", "letter-spacing", "text-anchor", "dominant-baseline", "visibility"] as const;

/**
 * The SVG map as a standalone file. Every style is resolved to its value (a var(--hue-1) becomes rgb(...)), classes
 * and handlers are dropped, and the page background is drawn behind it. Fonts are named in font-family, not embedded:
 * where the file is opened without them it falls back, as the SVG spec says.
 */
export function svgFile(svg: SVGSVGElement): string {
  const clone = svg.cloneNode(true) as SVGSVGElement;
  const from = [svg, ...svg.querySelectorAll("*")], to = [clone, ...clone.querySelectorAll("*")];
  from.forEach((el, i) => {
    const c = to[i], cs = getComputedStyle(el);
    c.removeAttribute("class");
    c.removeAttribute("style");
    for (const a of [...c.attributes]) if (/^(on|tabindex$|aria-|role$)/i.test(a.name)) c.removeAttribute(a.name);
    if (c.tagName.toLowerCase() === "title") return;
    for (const p of PAINT) { const v = cs.getPropertyValue(p); if (v) c.setAttribute(p, v); }
  });
  const vb = (svg.getAttribute("viewBox") ?? "0 0 100 100").split(/\s+/).map(Number);
  const [x, y, w, h] = vb.length === 4 && vb.every(Number.isFinite) ? vb : [0, 0, 100, 100];
  const box = svg.getBoundingClientRect();
  clone.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  clone.setAttribute("viewBox", `${x} ${y} ${w} ${h}`);
  clone.setAttribute("width", String(Math.round(box.width) || 1200));
  clone.setAttribute("height", String(Math.round(box.height) || 800));
  const bg = document.createElementNS("http://www.w3.org/2000/svg", "rect");
  for (const [k, v] of Object.entries({ x, y, width: w, height: h, fill: getComputedStyle(document.body).backgroundColor || "#ffffff" })) bg.setAttribute(k, String(v));
  clone.insertBefore(bg, clone.firstChild);
  return `<?xml version="1.0" encoding="UTF-8"?>\n${new XMLSerializer().serializeToString(clone)}\n`;
}
