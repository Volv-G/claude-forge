/** Width maths of the resizable projects panel. */

const MIN_PANEL = 280;
const MIN_CHAT = 360;

/** Bounds for the projects panel width in a page of `pageWidth` px. */
export function panelBounds(pageWidth: number): { min: number; max: number } {
  const max = Math.max(MIN_PANEL, Math.min(Math.floor(pageWidth * 0.6), pageWidth - MIN_CHAT));
  return { min: MIN_PANEL, max };
}

export function clampPanelWidth(width: number, pageWidth: number): number {
  const { min, max } = panelBounds(pageWidth);
  return Math.round(Math.min(max, Math.max(min, width)));
}

/** The width the panel has until the user resizes it. */
export function defaultPanelWidth(pageWidth: number): number {
  return clampPanelWidth(Math.max(320, pageWidth * 0.26), pageWidth);
}

/** The two full-height views phones switch between. */
export type MobileView = "chat" | "project";

/** A stored mobile view; anything but "project" is the chat. */
export function parseMobileView(raw: string | null): MobileView {
  return raw === "project" ? "project" : "chat";
}

/** A stored panel width; null (use the default) unless it is a positive number. */
export function parsePanelWidth(raw: string | null): number | null {
  const n = Number(raw);
  return Number.isFinite(n) && n > 0 ? n : null;
}
