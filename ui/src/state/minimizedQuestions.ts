import { useCallback, useEffect, useState } from "react";
import type { Question } from "../api/types";
import { isMinimized, minimize, parseMinimized, pruneMinimized, restore, type MinimizedStore } from "../util/minimizedQuestions";

const storageKey = (user: string) => `forge.minimizedQuestions.${user}`;

function load(user: string): MinimizedStore {
  try {
    return parseMinimized(localStorage.getItem(storageKey(user)));
  } catch {
    return {};
  }
}

/** The minimized question dialogs of `user`, persisted in localStorage. */
export function useMinimizedQuestions(user: string, questions: Question[]) {
  const [store, setStore] = useState<MinimizedStore>(() => load(user));
  useEffect(() => setStore(load(user)), [user]);
  const update = useCallback(
    (fn: (s: MinimizedStore) => MinimizedStore) =>
      setStore((s) => {
        const next = fn(s);
        if (next === s) return s;
        try {
          localStorage.setItem(storageKey(user), JSON.stringify(next));
        } catch {
          /* private mode / quota: keep it in memory */
        }
        return next;
      }),
    [user],
  );
  useEffect(() => {
    update((s) => {
      const p = pruneMinimized(s, questions);
      return Object.keys(p).length === Object.keys(s).length ? s : p;
    });
  }, [questions, update]);
  return {
    isMinimized: (q: Question) => isMinimized(store, q),
    minimize: (qs: Question[]) => update((s) => minimize(s, qs)),
    restore: (qs: Question[]) => update((s) => restore(s, qs)),
  };
}
