import type { Execution, JsonValue, Run } from "../api/types";

/** Resolve a wire's JSON path (`.items[0]["k k"]`) in a value; missing gives undefined. */
export function resolvePath(v: unknown, path: string): unknown {
  let cur: unknown = v;
  const re = /\.([A-Za-z0-9_-]+)|\[(\d+)\]|\[(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)')\]/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(path)) !== null) {
    if (cur === null || cur === undefined || typeof cur !== "object") return undefined;
    const key = m[1] ?? m[3] ?? m[4];
    if (m[2] !== undefined) cur = (cur as JsonValue[])[Number(m[2])];
    else if (/^\d+$/.test(key) && Array.isArray(cur)) cur = cur[Number(key)];
    else cur = (cur as Record<string, unknown>)[key.replace(/\\(.)/g, "$1")];
  }
  return cur;
}

/** Pretty JSON, truncated, for tooltips. */
export function valueText(v: unknown, max = 600): string {
  let s: string;
  try {
    s = typeof v === "string" ? v : (JSON.stringify(v, null, 2) ?? String(v));
  } catch {
    s = String(v);
  }
  return s.length > max ? `${s.slice(0, max)}… (${s.length} chars)` : s;
}

/** Executions grouped by graph node (all activations, oldest first). */
export function nodeExecutions(run: Run): Map<string, Execution[]> {
  const out = new Map<string, Execution[]>();
  for (const e of Object.values(run.executions)) {
    if (e.kind === "pipeline") continue;
    // Pre-v2 runs have no graph: every top-level execution is its own node.
    const key = run.graph ? e.node_id : e.parent === "root" ? e.id : null;
    if (key === null) continue;
    (out.get(key) ?? out.set(key, []).get(key)!).push(e);
  }
  for (const list of out.values()) list.sort((a, b) => (a.activation ?? 0) - (b.activation ?? 0));
  return out;
}
