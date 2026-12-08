import { useCallback, useState } from "react";
import { api } from "../api/client";
import type { GrantList } from "../api/types";
import { usePolling } from "./usePolling";

/**
 * The grants listing (`GET /api/grants`), polled every 10 s and reloaded at once after an action (`reload`).
 * `enabled` is false for users who can't see grants (viewers) and while signed out; `project` limits the listing.
 */
export function useGrants(enabled: boolean, project?: string): { data: GrantList | null; error: string | null; reload: () => void } {
  const [data, setData] = useState<GrantList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reload = usePolling(() => api.grants(project ? { project } : {}), { onData: (d) => (setData(d), setError(null)), onError: (e) => setError(e.message), intervalMs: 10000, enabled, onReset: () => setData(null) }, [project]);
  return { data, error, reload: useCallback(() => void reload(), [reload]) };
}
