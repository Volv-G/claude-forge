import type { EventEnvelope, Execution, LogEntry, Run, RunSummary, Snapshot } from "../api/types";

/**
 * All live state of one run. Fed by the SSE snapshot + events and by on-demand
 * log history fetches; components only read from here.
 */
export interface RunState {
  run: Run | null;
  /** Highest envelope seq applied (snapshot seq or later). */
  seq: number;
  /** Log entries per execution id, sorted by seq, de-duplicated. */
  logs: Record<string, LogEntry[]>;
  /** Execution ids whose history has been fetched. */
  logsLoaded: Record<string, boolean>;
  connected: boolean;
  error: string | null;
}

export type RunAction =
  | { type: "snapshot"; snapshot: Snapshot }
  | { type: "event"; envelope: EventEnvelope }
  | { type: "run_refreshed"; run: Run }
  | { type: "logs_loaded"; executionId: string; entries: LogEntry[] }
  | { type: "connection"; connected: boolean }
  | { type: "error"; error: string | null }
  | { type: "reset" };

export const initialRunState: RunState = {
  run: null,
  seq: 0,
  logs: {},
  logsLoaded: {},
  connected: false,
  error: null,
};

function mergeLogs(existing: LogEntry[] | undefined, incoming: LogEntry[]): LogEntry[] {
  if (!existing || existing.length === 0) {
    return [...incoming].sort((a, b) => a.seq - b.seq);
  }
  const seen = new Set(existing.map((e) => e.seq));
  const fresh = incoming.filter((e) => !seen.has(e.seq));
  if (fresh.length === 0) return existing;
  const last = existing[existing.length - 1].seq;
  // Fast path: live events arrive in order.
  if (fresh.every((e) => e.seq > last)) return [...existing, ...fresh];
  return [...existing, ...fresh].sort((a, b) => a.seq - b.seq);
}

function applySummary(run: Run, s: RunSummary): Run {
  return {
    ...run,
    status: s.status,
    paused: s.paused,
    ended_at: s.ended_at,
    error: s.error,
    label: s.label,
    // The summary says whether the run is parked; the run keeps its checkpoint while it is.
    parked: s.parked ? (run.parked || true) : null,
  };
}

function upsertExecution(run: Run, e: Execution): Run {
  return { ...run, executions: { ...run.executions, [e.id]: e } };
}

export function runReducer(state: RunState, action: RunAction): RunState {
  switch (action.type) {
    case "reset":
      return initialRunState;
    case "snapshot":
      return { ...state, run: action.snapshot.run, seq: action.snapshot.seq, error: null };
    case "run_refreshed":
      if (!state.run) return { ...state, run: action.run };
      return state.run.id === action.run.id
        ? { ...state, run: { ...action.run, executions: { ...action.run.executions, ...pickNewer(state.run, action.run) } } }
        : state;
    case "event": {
      const env = action.envelope;
      if (env.seq <= state.seq || !state.run) return state;
      const next: RunState = { ...state, seq: env.seq };
      switch (env.type) {
        case "run":
          next.run = applySummary(state.run, env.run);
          break;
        case "execution":
          next.run = upsertExecution(state.run, env.execution);
          break;
        case "log":
          next.logs = { ...state.logs, [env.execution_id]: mergeLogs(state.logs[env.execution_id], [env.entry]) };
          break;
      }
      return next;
    }
    case "logs_loaded":
      return {
        ...state,
        logs: { ...state.logs, [action.executionId]: mergeLogs(state.logs[action.executionId], action.entries) },
        logsLoaded: { ...state.logsLoaded, [action.executionId]: true },
      };
    case "connection":
      return state.connected === action.connected ? state : { ...state, connected: action.connected };
    case "error":
      return { ...state, error: action.error };
  }
}

/**
 * A refetched Run may be older than live events already applied for some
 * executions; keep whichever copy looks further along.
 */
export function pickNewer(current: Run, fetched: Run): Record<string, Execution> {
  const out: Record<string, Execution> = {};
  for (const [id, cur] of Object.entries(current.executions)) {
    const f = fetched.executions[id];
    if (!f) {
      out[id] = cur;
      continue;
    }
    const curDone = !!cur.ended_at;
    const fDone = !!f.ended_at;
    if (curDone && !fDone) out[id] = cur;
  }
  return out;
}
