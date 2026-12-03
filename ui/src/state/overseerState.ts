import { useEffect, useReducer } from "react";
import { subscribeOverseer } from "../api/client";
import { overseerInitial, overseerReducer } from "../util/overseer";
import type { OverseerState } from "../util/overseer";

export type { OverseerState };

/** Subscribes to the overseer stream (chat events, changed cards, questions). */
export function useOverseerStream(): OverseerState {
  const [state, dispatch] = useReducer(overseerReducer, overseerInitial);
  useEffect(() => {
    let alive = true;
    const unsubscribe = subscribeOverseer({
      onSnapshot: (snapshot) => alive && dispatch({ type: "snapshot", snapshot }),
      onChat: (event) => alive && dispatch({ type: "chat", event }),
      onProject: (id, card) => alive && dispatch({ type: "project", id, card }),
      onQuestion: (question) => alive && dispatch({ type: "question", question }),
      onConnection: (connected) => alive && dispatch({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      unsubscribe();
    };
  }, []);
  return state;
}
