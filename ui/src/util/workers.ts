import type { Worker } from "../api/types/workers";

export function workerHasMemory(w: Worker): boolean {
  return Object.values(w.instances ?? {}).some((i) => !!i.session_id);
}

export function workerLastUsed(w: Worker): string | undefined {
  return Object.values(w.instances ?? {})
    .map((i) => i.last_used_at)
    .filter((t): t is string => !!t)
    .sort()
    .pop();
}
