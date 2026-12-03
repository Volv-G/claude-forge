// Pure helpers for built-in worker types (no React/DOM, so `npm test` can run them).
import type { Worker, WorkerType } from "../api/types";

/** Default name for a new worker of `typeId`: the type id, or `<id>-2`, `<id>-3`... if taken. */
export function suggestWorkerName(typeId: string, existing: string[]): string {
  const taken = new Set(existing);
  if (!taken.has(typeId)) return typeId;
  for (let i = 2; ; i++) {
    if (!taken.has(`${typeId}-${i}`)) return `${typeId}-${i}`;
  }
}

/** Badge next to a worker's name: its type (`built-in` when the name equals the type id), or unknown type; none for custom workers. */
export function typeBadge(w: Pick<Worker, "name" | "type">, types: WorkerType[]): { text: string; unknown: boolean } | null {
  if (!w.type) return null;
  if (!types.some((t) => t.id === w.type)) return { text: "unknown type", unknown: true };
  return { text: w.type === w.name ? "built-in" : w.type, unknown: false };
}

/** Lines like `permission: bypassPermissions (built-in: acceptEdits)` for the fields a typed worker overrides. */
export function overrideLines(w: Worker, types: WorkerType[]): string[] {
  const t = w.type ? types.find((x) => x.id === w.type) : undefined;
  if (!t) return [];
  const out: string[] = [];
  if (w.model && w.model !== t.model) out.push(`model: ${w.model} (built-in: ${t.model ?? "default"})`);
  if (w.permission_mode && w.permission_mode !== t.permission_mode) out.push(`permission: ${w.permission_mode} (built-in: ${t.permission_mode ?? "default"})`);
  const list = (v: string[]) => (v.length ? v.join(", ") : "none");
  if (w.allowed_tools.length > 0 && list(w.allowed_tools) !== list(t.allowed_tools)) out.push(`allowed tools: ${list(w.allowed_tools)} (built-in: ${list(t.allowed_tools)})`);
  if (w.disallowed_tools.length > 0 && list(w.disallowed_tools) !== list(t.disallowed_tools)) out.push(`disallowed tools: ${list(w.disallowed_tools)} (built-in: ${list(t.disallowed_tools)})`);
  return out;
}
