/** Collapsed state and order of the sections of a side panel, kept per user in localStorage (one key for all projects). */

export type PanelLayout = { order: string[]; collapsed: string[] };

export const PROJECT_PANEL_KEY = "forge.projectPanelLayout";

export const emptyLayout = (): PanelLayout => ({ order: [], collapsed: [] });

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);

export function loadLayout(store: Store | null, key: string): PanelLayout {
  try {
    const raw = store?.getItem(key);
    if (!raw) return emptyLayout();
    const v = JSON.parse(raw);
    return { order: strings(v?.order), collapsed: strings(v?.collapsed) };
  } catch {
    return emptyLayout();
  }
}

export function saveLayout(store: Store | null, key: string, layout: PanelLayout): void {
  try {
    if (layout.order.length === 0 && layout.collapsed.length === 0) store?.removeItem(key);
    else store?.setItem(key, JSON.stringify(layout));
  } catch {
    /* storage full or blocked: the layout just doesn't persist */
  }
}

/** Sections whose default place is the top: when a saved layout lacks them they go first, not last (the project section was added later). */
export const TOP_IDS = ["projects", "project"];

/** The overseer page's side pane keeps its own layout. */
export const OVERSEER_PANEL_KEY = "forge.overseerPanelLayout";

/** The ids in display order: saved order first (removed ids ignored); unknown/new ids are appended in their natural order, except `TOP_IDS`. */
export function orderedIds(ids: string[], saved: string[]): string[] {
  const known = new Set(ids);
  const out: string[] = [];
  const seen = new Set<string>();
  const add = (id: string) => {
    if (!seen.has(id)) (seen.add(id), out.push(id));
  };
  for (const id of TOP_IDS) if (known.has(id) && !saved.includes(id)) add(id);
  for (const id of saved) if (known.has(id)) add(id);
  for (const id of ids) add(id);
  return out;
}

export function toggleCollapsed(layout: PanelLayout, id: string): PanelLayout {
  const has = layout.collapsed.includes(id);
  return { ...layout, collapsed: has ? layout.collapsed.filter((x) => x !== id) : [...layout.collapsed, id] };
}

/** Moves `id` to index `to` of the displayed order `ids` (the result becomes the saved order). */
export function moveTo(layout: PanelLayout, ids: string[], id: string, to: number): PanelLayout {
  const cur = orderedIds(ids, layout.order);
  const from = cur.indexOf(id);
  if (from < 0) return layout;
  const t = Math.max(0, Math.min(cur.length - 1, to));
  if (t === from) return { ...layout, order: cur };
  cur.splice(from, 1);
  cur.splice(t, 0, id);
  return { ...layout, order: cur };
}

/** Move one step up (-1) or down (+1). */
export function moveBy(layout: PanelLayout, ids: string[], id: string, delta: -1 | 1): PanelLayout {
  const i = orderedIds(ids, layout.order).indexOf(id);
  return i < 0 ? layout : moveTo(layout, ids, id, i + delta);
}

/** Drop `dragged` onto `target`: it takes the target's place (before it when moving up, after it when moving down). */
export function dropOn(layout: PanelLayout, ids: string[], dragged: string, target: string): PanelLayout {
  if (dragged === target) return layout;
  const cur = orderedIds(ids, layout.order);
  const to = cur.indexOf(target);
  return to < 0 ? layout : moveTo(layout, ids, dragged, to);
}

export const resetLayout = (): PanelLayout => emptyLayout();
