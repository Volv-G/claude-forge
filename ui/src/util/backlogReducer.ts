import type { Backlog, BacklogChange } from "../api/types";

export interface BacklogState {
  backlog: Backlog | null;
  connected: boolean;
}

export type BacklogAction =
  | { type: "reset" }
  | { type: "snapshot"; backlog: Backlog }
  | { type: "change"; change: BacklogChange }
  /** The backlog fetched over HTTP (before the stream is up, or after a change of ours). */
  | { type: "refreshed"; backlog: Backlog }
  | { type: "connection"; connected: boolean };

export const initialBacklogState: BacklogState = { backlog: null, connected: false };

/** The newer of two copies of a backlog (by revision; equal: the second, which carries the derived fields of a fetch). */
export function pickNewer(current: Backlog | null, incoming: Backlog): Backlog {
  return current && current.rev > incoming.rev ? current : incoming;
}

/**
 * Applies the backlog stream: every change carries the whole backlog (the server derives `ready` only for fetched
 * copies, so those fields are carried over for items that didn't change), and an older one is ignored.
 */
export function backlogReducer(state: BacklogState, action: BacklogAction): BacklogState {
  switch (action.type) {
    case "reset":
      return initialBacklogState;
    case "connection":
      return { ...state, connected: action.connected };
    case "snapshot":
    case "refreshed":
      return { ...state, backlog: pickNewer(state.backlog, action.backlog) };
    case "change": {
      const next = action.change.state;
      if (state.backlog && state.backlog.rev >= next.rev) return state;
      // Changes carry no derived fields: a queued item is ready (the planner blocks the others).
      const items = Object.fromEntries(Object.entries(next.items).map(([id, i]) => [id, { ...i, ready: i.ready ?? i.status === "queued" }]));
      return { ...state, backlog: { ...next, items, derived_state: next.derived_state ?? deriveState(next), spent_usd: next.spent_usd ?? spentOf(next) } };
    }
  }
}

/** What the server derives: idle and done need an empty backlog. */
export function deriveState(b: Backlog): NonNullable<Backlog["derived_state"]> {
  if (b.state !== "active") return b.state;
  const open = Object.values(b.items).some((i) => !["succeeded", "failed", "skipped", "cancelled"].includes(i.status));
  if (open) return "active";
  return b.settings.keep_open ? "idle" : "done";
}

/** The cost so far: what the attempts of all items cost. */
export function spentOf(b: Backlog): number {
  return Object.values(b.items).reduce((s, i) => s + i.attempts.reduce((t, a) => t + (a.cost_usd ?? 0), 0), 0);
}
