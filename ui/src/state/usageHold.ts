import { useCallback, useEffect, useState } from "react";
import { api } from "../api/client";
import type { HoldView } from "../api/types";

/** The Forge-wide usage hold, polled every 10 s (like the health badge), reloaded at once after an
 *  action (`reload`) and when the hold's `until` passes. */
export function useUsageHold(enabled: boolean): { view: HoldView | null; reload: () => void } {
  const [view, setView] = useState<HoldView | null>(null);
  const load = useCallback(() => {
    api
      .usageHold()
      .then(setView)
      .catch(() => {});
  }, []);
  useEffect(() => {
    if (!enabled) return;
    load();
    const t = setInterval(load, 10000);
    return () => clearInterval(t);
  }, [enabled, load]);
  const until = view?.hold && !view.probing && !view.lapsed ? view.hold.until : null;
  useEffect(() => {
    if (!enabled || !until) return;
    const ms = new Date(until).getTime() - Date.now();
    if (ms <= 0 || ms > 2 ** 31 - 1) return;
    const t = setTimeout(load, ms + 500);
    return () => clearTimeout(t);
  }, [enabled, until, load]);
  return { view, reload: load };
}
