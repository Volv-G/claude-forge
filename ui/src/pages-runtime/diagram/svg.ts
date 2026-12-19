// Client-side export: an SVG string from the render model, and a PNG through <canvas> (browser only, no network).
import type { DiagramDoc } from "./format.ts";
import { resolveKinds, estimateMeasure, type KindRegistry, type Measure } from "./kinds.ts";
import { GROUP_CAPTION, renderModel, textStartY, themeFor, type DiagramTheme } from "./model.ts";
import { LINE_HEIGHT } from "./kinds.ts";

export interface ExportOptions {
  theme?: "light" | "dark" | DiagramTheme;
  /** `canvas`: the theme's canvas colour behind the diagram (default); `transparent`: none. */
  background?: "canvas" | "transparent";
  margin?: number;
  kinds?: KindRegistry;
  measure?: Measure;
  /** PNG only: pixel ratio (default 2). */
  scale?: number;
}

const FONT = "system-ui, -apple-system, Segoe UI, sans-serif";
export const xmlEscape = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
const n = (v: number) => String(Math.round(v * 100) / 100);

/** An SVG document of the diagram: XML-escaped labels, explicit colours, no CSS, scripts or foreignObject. */
export function diagramToSvg(doc: DiagramDoc, opts: ExportOptions = {}): string {
  const theme = typeof opts.theme === "object" ? opts.theme : themeFor(opts.theme ?? "light");
  const margin = opts.margin ?? 24;
  const model = renderModel(doc, opts.kinds ?? resolveKinds(), theme, opts.measure ?? estimateMeasure);
  const b = model.bounds;
  const w = Math.max(40, Math.ceil(b.w + margin * 2));
  const h = Math.max(40, Math.ceil(b.h + margin * 2));
  const vx = Math.floor(b.x - margin);
  const vy = Math.floor(b.y - margin);
  const out: string[] = [`<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vx} ${vy} ${w} ${h}" width="${w}" height="${h}" font-family="${xmlEscape(FONT)}" font-size="13">`];
  if (doc.title) out.push(`<title>${xmlEscape(doc.title)}</title>`);
  if ((opts.background ?? "canvas") === "canvas") out.push(`<rect x="${vx}" y="${vy}" width="${w}" height="${h}" fill="${theme.canvas}"/>`);
  for (const g of model.groups) {
    out.push(`<rect x="${n(g.x)}" y="${n(g.y)}" width="${n(g.w)}" height="${n(g.h)}" rx="8" fill="${theme.groupFill}" stroke="${theme.groupStroke}" stroke-dasharray="6 4"/>`);
    out.push(`<text x="${n(g.x + 10)}" y="${n(g.y + GROUP_CAPTION / 2 + 1)}" dominant-baseline="central" font-size="12" fill="${theme.muted}">${xmlEscape(g.label)}</text>`);
  }
  for (const e of model.edges) {
    out.push(`<path d="${e.d}" fill="none" stroke="${theme.edge}" stroke-width="1.5"${e.dashed ? ' stroke-dasharray="6 4"' : ""}/>`);
    for (const hd of e.heads) out.push(`<path d="${hd}" fill="${theme.edge}"/>`);
  }
  for (const e of model.edges) {
    if (!e.label) continue;
    const l = e.label;
    out.push(`<rect x="${n(l.x - l.w / 2)}" y="${n(l.y - l.h / 2)}" width="${n(l.w)}" height="${n(l.h)}" rx="4" fill="${theme.labelBg}" fill-opacity="0.9"/>`);
    out.push(`<text x="${n(l.x)}" y="${n(l.y)}" text-anchor="middle" dominant-baseline="central" font-size="12" fill="${theme.text}">${xmlEscape(l.text)}</text>`);
  }
  for (const nd of model.nodes) {
    const { box } = nd;
    const x = box.x - box.w / 2;
    const y = box.y - box.h / 2;
    out.push(`<g transform="translate(${n(x)} ${n(y)})">`);
    out.push(`<path d="${nd.outline.d}" fill="${nd.fill}" stroke="${nd.stroke}" stroke-width="1.5"${nd.dash ? ` stroke-dasharray="${xmlEscape(nd.dash)}"` : ""}/>`);
    for (const x2 of nd.outline.extra) out.push(`<path d="${x2}" fill="none" stroke="${nd.stroke}" stroke-width="1.5"/>`);
    const y0 = textStartY(box.h, nd.lines.length);
    const spans = nd.lines.map((ln, i) => `<tspan x="${n(box.w / 2)}" y="${n(y0 + i * LINE_HEIGHT)}">${xmlEscape(ln)}</tspan>`).join("");
    out.push(`<text text-anchor="middle" dominant-baseline="central" fill="${nd.textColor}">${spans}</text>`);
    out.push("</g>");
  }
  out.push("</svg>");
  return out.join("\n");
}

/** A PNG of the diagram (SVG -> Image -> canvas). Browser only; rejects where canvas export isn't available. */
export async function diagramToPng(doc: DiagramDoc, opts: ExportOptions = {}): Promise<Blob> {
  if (typeof document === "undefined" || typeof Image === "undefined") throw new Error("PNG export isn't available here; use SVG");
  const svg = diagramToSvg(doc, opts);
  const m = /viewBox="[-\d.]+ [-\d.]+ (\d+) (\d+)"/.exec(svg);
  const w = m ? Number(m[1]) : 400;
  const h = m ? Number(m[2]) : 300;
  const scale = opts.scale ?? 2;
  const url = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml;charset=utf-8" }));
  try {
    const img = new Image();
    await new Promise<void>((ok, fail) => {
      img.onload = () => ok();
      img.onerror = () => fail(new Error("PNG export isn't available in this browser; use SVG"));
      img.src = url;
    });
    const canvas = document.createElement("canvas");
    canvas.width = Math.ceil(w * scale);
    canvas.height = Math.ceil(h * scale);
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("PNG export isn't available in this browser; use SVG");
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
    return await new Promise<Blob>((ok, fail) => {
      try {
        canvas.toBlob((b) => (b ? ok(b) : fail(new Error("PNG export isn't available in this browser; use SVG"))), "image/png");
      } catch {
        fail(new Error("PNG export isn't available in this browser; use SVG"));
      }
    });
  } finally {
    URL.revokeObjectURL(url);
  }
}
