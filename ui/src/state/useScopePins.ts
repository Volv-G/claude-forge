import { useCallback, useEffect, useState } from "react";
import { api } from "../api/client";
import type { PinScope, PinView } from "../api/types";
import { PINS_CHANGED, announcePinsChanged } from "../util/pins";
import { usePolling } from "./usePolling";

export interface ScopePins {
  pins: PinView[];
  /** Pin by ref; errors go to `onError`. */
  pin: (ref: string) => Promise<void>;
  unpin: (id: string) => Promise<void>;
}

/**
 * A scope's pins for the places that pin things (run header, execution panel, log lines). Loads once
 * and when PINS_CHANGED fires (the `pins` change notification, or one of our own actions); no polling.
 * `scope` null: nothing to pin into (a run without a project).
 */
export function useScopePins(scope: PinScope | null, onError: (message: string | null) => void): ScopePins {
  const [pins, setPins] = useState<PinView[]>([]);
  const key = scope === null ? null : scope === "overseer" ? "overseer" : scope.project;
  const reload = usePolling(
    () => api.pins(scope!),
    { onData: (r) => setPins(r.pins), onError: () => {}, enabled: key !== null, onReset: () => setPins([]) },
    [key],
  );
  useEffect(() => {
    window.addEventListener(PINS_CHANGED, reload);
    return () => window.removeEventListener(PINS_CHANGED, reload);
  }, [reload]);
  const act = useCallback(
    async (fn: () => Promise<unknown>) => {
      try {
        onError(null);
        await fn();
        announcePinsChanged();
      } catch (e) {
        onError((e as Error).message);
      }
    },
    [onError],
  );
  const pin = useCallback((ref: string) => act(() => api.pin(scope!, { ref })), [act, scope]);
  const unpin = useCallback((id: string) => act(() => api.unpin(scope!, id)), [act, scope]);
  return { pins, pin, unpin };
}
