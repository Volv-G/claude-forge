// (Plain helpers, no runtime imports: unit-tested with node's type stripping.)

/** Dev-only render counter: `countRender("Entry")` in a component body; read with `renderCounts()` (or `window.__renders`). Off unless enabled. */
const counts = new Map<string, number>();
let enabled = false;

export function enableRenderCount(on = true): void {
  enabled = on;
  if (on) counts.clear();
}

export function countRender(name: string): void {
  if (enabled) counts.set(name, (counts.get(name) ?? 0) + 1);
}

export function renderCounts(): Record<string, number> {
  return Object.fromEntries(counts);
}
