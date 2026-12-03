import { useEffect, useState } from "react";
import { usePolling } from "./usePolling";
import { api } from "../api/client";
import type { Question, Run } from "../api/types";

/**
 * Questions agents of this run asked the user. Fetched on mount, whenever a node's
 * "waiting for you" flag changes (the run stream carries that), and polled while the
 * run is live (non-blocking questions don't set the flag).
 */
export function useRunQuestions(runId: string, run: Run | null): Question[] {
  const [questions, setQuestions] = useState<Question[]>([]);
  const waiting = run
    ? Object.values(run.executions)
        .filter((e) => e.awaiting_human)
        .map((e) => e.id)
        .join("|")
    : "";
  const live = run?.status === "running";
  const load = usePolling(
    () => api.runQuestions(runId),
    { onData: (r) => setQuestions(r.questions), onError: () => {}, intervalMs: 5000, immediate: false, enabled: live },
    [runId],
  );
  useEffect(() => {
    setQuestions([]);
  }, [runId]);
  // Also when a node's flag changes or the run's status changes.
  useEffect(() => void load(), [load, runId, waiting, run?.status]);
  return questions;
}
