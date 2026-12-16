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

/** Dragging the splitter so the panel would be narrower than this many px snaps it collapsed. */
export const COLLAPSE_BELOW = 200;

/** True when a drag that would make the panel `rawWidth` px wide should collapse it instead of clamping. */
export function shouldSnapCollapse(rawWidth: number): boolean {
  return rawWidth < COLLAPSE_BELOW;
}

/** A stored collapsed flag ("1" = collapsed); anything else is open. */
export function parseCollapsed(raw: string | null): boolean {
  return raw === "1";
}

/** The localStorage key of the collapsed flag, next to the width key. */
export function collapsedKey(widthKey: string): string {
  return `${widthKey}Collapsed`;
}

/** Whether Ctrl+\ (Cmd+\ on a Mac) was pressed: the shortcut that toggles the side panel. */
export function isCollapseShortcut(e: { key: string; ctrlKey?: boolean; metaKey?: boolean; altKey?: boolean; shiftKey?: boolean }): boolean {
  return e.key === "\\" && !!(e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey;
}

/** The persisted width/collapse state of the panel; `width` survives a collapse so reopening restores it. */
export interface PanelState {
  width: number | null;
  collapsed: boolean;
}

export function toggleCollapse(s: PanelState): PanelState {
  return { ...s, collapsed: !s.collapsed };
}

/** Commits a new width; resizing always reopens the panel. null resets to the default width. */
export function withWidth(_s: PanelState, width: number | null): PanelState {
  return { width, collapsed: false };
}

/** Loads the state from a storage-like object. */
export function loadPanelState(store: Pick<Storage, "getItem">, widthKey: string): PanelState {
  return { width: parsePanelWidth(store.getItem(widthKey)), collapsed: parseCollapsed(store.getItem(collapsedKey(widthKey))) };
}

/** Saves the state: the width key is removed for the default width; the collapsed flag only exists while collapsed. */
export function savePanelState(store: Pick<Storage, "setItem" | "removeItem">, widthKey: string, s: PanelState): void {
  if (s.width === null) store.removeItem(widthKey);
  else store.setItem(widthKey, String(s.width));
  if (s.collapsed) store.setItem(collapsedKey(widthKey), "1");
  else store.removeItem(collapsedKey(widthKey));
}
