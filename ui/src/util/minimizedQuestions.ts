import type { Question } from "../api/types";

/**
 * Which question dialogs the user minimized, remembered per user so a minimized
 * question does not pop up again on every page visit or refresh.
 *
 * Rules (kept simple):
 *  - A question is minimized when its entry exists AND the entry's `sig` still
 *    equals the question's current signature. The signature is its triage state, so
 *    a minimized question that is escalated by the overseer to the user (triage
 *    changes) pops up again. A NEW question has no entry and pops up normally.
 *  - Entries of questions that are no longer open are pruned (see `pruneMinimized`).
 */
export type MinimizedStore = Record<string, { sig: string; at: number }>;

/** Entries of a scope that was not seen for this long are dropped even if we could not tell. */
export const MINIMIZED_MAX_AGE_MS = 30 * 24 * 3600 * 1000;

/** Question ids repeat across projects and runs: scope them. */
export function scopeOf(q: Pick<Question, "project" | "asker">): string {
  return q.project || q.asker?.run_id || "";
}
export function questionKey(q: Pick<Question, "id" | "project" | "asker">): string {
  return `${scopeOf(q)}/${q.id}`;
}
const signature = (q: Pick<Question, "triage">): string => q.triage ?? "";

export function parseMinimized(raw: string | null): MinimizedStore {
  if (!raw) return {};
  try {
    const v = JSON.parse(raw);
    if (!v || typeof v !== "object" || Array.isArray(v)) return {};
    const out: MinimizedStore = {};
    for (const [k, e] of Object.entries(v as Record<string, unknown>)) {
      const x = e as { sig?: unknown; at?: unknown } | null;
      if (x && typeof x.sig === "string" && typeof x.at === "number") out[k] = { sig: x.sig, at: x.at };
    }
    return out;
  } catch {
    return {};
  }
}

export function isMinimized(store: MinimizedStore, q: Question): boolean {
  const e = store[questionKey(q)];
  return !!e && e.sig === signature(q);
}

export function minimize(store: MinimizedStore, qs: Question[], now = Date.now()): MinimizedStore {
  const out = { ...store };
  for (const q of qs) out[questionKey(q)] = { sig: signature(q), at: now };
  return out;
}

export function restore(store: MinimizedStore, qs: Question[]): MinimizedStore {
  const out = { ...store };
  for (const q of qs) delete out[questionKey(q)];
  return out;
}

/**
 * Drops entries whose question is not open any more. `questions` is what the dialog
 * currently knows; only scopes it mentions are pruned (a run page does not know the
 * questions of other projects), except entries older than the max age, which go always.
 */
export function pruneMinimized(store: MinimizedStore, questions: Question[], now = Date.now()): MinimizedStore {
  const open = new Set(questions.filter((q) => q.status === "open").map(questionKey));
  const scopes = new Set(questions.map(scopeOf));
  const out: MinimizedStore = {};
  for (const [k, e] of Object.entries(store)) {
    const scope = k.slice(0, k.lastIndexOf("/"));
    const stale = now - e.at > MINIMIZED_MAX_AGE_MS;
    if (stale || (scopes.has(scope) && !open.has(k))) continue;
    out[k] = e;
  }
  return out;
}
