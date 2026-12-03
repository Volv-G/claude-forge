import { useCallback, useState } from "react";

export interface ActionOptions {
  /** Ask first; the action is skipped when the user cancels. */
  confirmText?: string;
  /** Runs after the action succeeded. */
  after?: () => void;
  /** Report `null` (clearing the previous error) before starting. Default true. */
  clearError?: boolean;
}

/**
 * An async user action: confirm → clear error → working → run → after, with a failure reported to `onError`
 * (`null` clears it). `working` is true while it runs.
 */
export function useAction(onError: (message: string | null) => void): {
  working: boolean;
  run: (fn: () => Promise<unknown>, opts?: ActionOptions) => Promise<void>;
} {
  const [working, setWorking] = useState(false);
  const run = useCallback(
    async (fn: () => Promise<unknown>, opts: ActionOptions = {}) => {
      if (opts.confirmText && !confirm(opts.confirmText)) return;
      if (opts.clearError !== false) onError(null);
      setWorking(true);
      try {
        await fn();
        opts.after?.();
      } catch (e) {
        onError((e as Error).message);
      } finally {
        setWorking(false);
      }
    },
    [onError],
  );
  return { working, run };
}
