import { useCallback, useEffect, useRef } from "react";
import { latestGuard } from "../util/latest";

export interface PollingOptions<T> {
  onData: (data: T) => void;
  onError?: (error: Error) => void;
  /** Reload this often; omit to load only when `deps` change. */
  intervalMs?: number;
  /** Load right away when `deps` change (default true). */
  immediate?: boolean;
  /** Skip everything while false. */
  enabled?: boolean;
  /** Called when `deps` change, before the first load (to clear what the old deps showed). */
  onReset?: () => void;
}

/**
 * Load now and then. A response is dropped when a newer load started or the deps changed or the component
 * unmounted, so a slow old answer never overwrites a newer one. Returns a manual `reload` going through the same guard.
 */
export function usePolling<T>(fetcher: () => Promise<T>, opts: PollingOptions<T>, deps: unknown[]): () => Promise<void> {
  const latest = useRef({ fetcher, opts });
  latest.current = { fetcher, opts };
  const guard = useRef(latestGuard());
  const reload = useCallback(async () => {
    const current = guard.current.next();
    try {
      const data = await latest.current.fetcher();
      if (current()) latest.current.opts.onData(data);
    } catch (e) {
      if (current()) latest.current.opts.onError?.(e as Error);
    }
  }, []);
  const enabled = opts.enabled !== false;
  useEffect(() => {
    if (!enabled) return;
    const g = guard.current;
    latest.current.opts.onReset?.();
    if (latest.current.opts.immediate !== false) void reload();
    const ms = latest.current.opts.intervalMs;
    const t = ms ? setInterval(() => void reload(), ms) : undefined;
    return () => {
      g.cancel();
      if (t) clearInterval(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, reload, ...deps]);
  return reload;
}
