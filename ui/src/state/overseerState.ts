import { useEffect, useReducer } from "react";
import { subscribeOverseer } from "../api/client";
import { overseerInitial, overseerReducer } from "../util/overseer";
import type { OverseerState } from "../util/overseer";
import { createBatcher } from "../util/eventBatcher";

export type { OverseerState };

type OverseerAction = Parameters<typeof overseerReducer>[1];

/**
 * Subscribes to the overseer stream (chat events, changed cards, questions). A burst of events (routine
 * run notices) is applied in one render; a snapshot or a connection change goes through at once, after
 * what is queued, so the order is kept.
 */
export function useOverseerStream(): OverseerState {
  const [state, dispatch] = useReducer(overseerReducer, overseerInitial);
  useEffect(() => {
    let alive = true;
    const batch = createBatcher<OverseerAction>((items) => {
      if (alive) for (const a of items) dispatch(a);
    });
    const now = (a: OverseerAction) => {
      batch.flush();
      if (alive) dispatch(a);
    };
    const unsubscribe = subscribeOverseer({
      onSnapshot: (snapshot) => now({ type: "snapshot", snapshot }),
      onChat: (event) => batch.push({ type: "chat", event }),
      onProject: (id, card) => batch.push({ type: "project", id, card }),
      onQuestion: (question) => batch.push({ type: "question", question }),
      onConnection: (connected) => now({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      batch.cancel();
      unsubscribe();
    };
  }, []);
  return state;
}
