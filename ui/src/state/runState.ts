import { useCallback, useEffect, useReducer, useRef } from "react";
import { api, subscribeRun } from "../api/client";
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
function pickNewer(current: Run, fetched: Run): Record<string, Execution> {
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

/** Connects to a run's event stream and exposes state + a log loader. */
export function useRunStream(runId: string) {
  const [state, dispatch] = useReducer(runReducer, initialRunState);
  const statusRef = useRef<string | null>(null);

  useEffect(() => {
    dispatch({ type: "reset" });
    statusRef.current = null;
    let alive = true;
    // Load once over HTTP so the page renders even if SSE is slow / blocked.
    api
      .run(runId)
      .then((run) => {
        if (alive) dispatch({ type: "run_refreshed", run });
      })
      .catch(() => {});
    const unsubscribe = subscribeRun(runId, {
      onSnapshot: (snapshot) => alive && dispatch({ type: "snapshot", snapshot }),
      onEvent: (envelope) => alive && dispatch({ type: "event", envelope }),
      onConnection: (connected) => alive && dispatch({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      unsubscribe();
    };
  }, [runId]);

  // When the run finishes, refetch to pick up final run outputs (RunSummary has none).
  const status = state.run?.status ?? null;
  useEffect(() => {
    const prev = statusRef.current;
    statusRef.current = status;
    if (prev === "running" && status !== null && status !== "running") {
      api
        .run(runId)
        .then((run) => dispatch({ type: "run_refreshed", run }))
        .catch(() => {});
    }
  }, [status, runId]);

  const loadLogs = useCallback(
    async (executionId: string) => {
      try {
        const { entries } = await api.logs(runId, executionId);
        dispatch({ type: "logs_loaded", executionId, entries });
      } catch (err) {
        dispatch({ type: "logs_loaded", executionId, entries: [] });
        console.warn("failed to load logs", err);
      }
    },
    [runId],
  );

  return { state, dispatch, loadLogs };
}
