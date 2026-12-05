import { useCallback, useEffect, useReducer, useRef } from "react";
import { api, subscribeRun } from "../api/client";
import { announcePinsChanged } from "../util/pins";
import { initialRunState, runReducer } from "../util/runReducer";

export { initialRunState, pickNewer, runReducer } from "../util/runReducer";
export type { RunAction, RunState } from "../util/runReducer";

/** Connects to a run's event stream and exposes state + a log loader. */
export function useRunStream(runId: string) {
  const [state, dispatch] = useReducer(runReducer, initialRunState);
  const statusRef = useRef<string | null>(null);

  useEffect(() => {
    dispatch({ type: "reset" });
    statusRef.current = null;
    let alive = true;
    // Prime and workers pin while a run works, and the run stream is what an open run view hears: a burst of
    // events tells the pin lists (run header, log lines) to reload, at most once a second.
    let pinTimer: ReturnType<typeof setTimeout> | undefined;
    const pinsMayHaveChanged = () => {
      if (!pinTimer) pinTimer = setTimeout(() => ((pinTimer = undefined), alive && announcePinsChanged()), 1000);
    };
    // Load once over HTTP so the page renders even if SSE is slow / blocked.
    api
      .run(runId)
      .then((run) => {
        if (alive) dispatch({ type: "run_refreshed", run });
      })
      .catch(() => {});
    const unsubscribe = subscribeRun(runId, {
      onSnapshot: (snapshot) => alive && dispatch({ type: "snapshot", snapshot }),
      onEvent: (envelope) => {
        if (!alive) return;
        dispatch({ type: "event", envelope });
        pinsMayHaveChanged();
      },
      onConnection: (connected) => alive && dispatch({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      clearTimeout(pinTimer);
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
