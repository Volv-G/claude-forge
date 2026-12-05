import { useCallback, useEffect, useReducer, useState } from "react";
import { api, subscribeBacklog } from "../api/client";
import { backlogReducer, initialBacklogState } from "../util/backlogReducer";

/**
 * A backlog and its live changes: fetched once over HTTP (so the page renders when SSE is slow), then
 * kept by the event stream. `reload` fetches again (after a change of ours, for the derived fields).
 */
export function useBacklog(project: string, id: string) {
  const [state, dispatch] = useReducer(backlogReducer, initialBacklogState);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    dispatch({ type: "reset" });
    setError(null);
    let alive = true;
    api
      .backlog(project, id)
      .then((backlog) => alive && (dispatch({ type: "refreshed", backlog }), setError(null)))
      .catch((e: Error) => alive && setError(e.message));
    const stop = subscribeBacklog(project, id, {
      onSnapshot: (backlog) => alive && dispatch({ type: "snapshot", backlog }),
      onChange: (change) => alive && dispatch({ type: "change", change }),
      onConnection: (connected) => alive && dispatch({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      stop();
    };
  }, [project, id]);

  const reload = useCallback(async () => {
    try {
      dispatch({ type: "refreshed", backlog: await api.backlog(project, id) });
      setError(null);
    } catch (e) {
      setError((e as Error).message);
    }
  }, [project, id]);

  return { backlog: state.backlog, connected: state.connected, error, setError, reload };
}
