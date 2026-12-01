import { useCallback, useEffect, useState } from "react";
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
  const load = useCallback(() => {
    api
      .runQuestions(runId)
      .then((r) => setQuestions(r.questions))
      .catch(() => {});
  }, [runId]);
  useEffect(() => {
    setQuestions([]);
  }, [runId]);
  useEffect(load, [load, waiting, run?.status]);
  useEffect(() => {
    if (!live) return;
    const t = setInterval(load, 5000);
    return () => clearInterval(t);
  }, [live, load]);
  return questions;
}
