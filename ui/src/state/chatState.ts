import { useEffect, useReducer, useRef } from "react";
import { subscribeChat } from "../api/client";
import { chatInitial, chatReducer } from "../util/chatReducer";
import type { ChatState } from "../util/chatReducer";
import type { ChatEvent } from "../api/types";
import { createBatcher } from "../util/eventBatcher";

export type { ChatState };

/**
 * Subscribes to `projectId`'s chat. `onActivity` is called for status and run
 * events so the caller can refresh project details (workers, runs list).
 */
export function useChatStream(projectId: string | null, onActivity?: (ev: ChatEvent) => void): ChatState {
  const [state, dispatch] = useReducer(chatReducer, chatInitial);
  const activity = useRef(onActivity);
  activity.current = onActivity;
  useEffect(() => {
    dispatch({ type: "reset" });
    if (!projectId) return;
    let alive = true;
    // A burst of events is one render; a snapshot or connection change flushes the queue first (order is kept).
    const batch = createBatcher<ChatEvent>((events) => {
      if (alive) for (const event of events) dispatch({ type: "event", event });
    });
    const unsubscribe = subscribeChat(projectId, {
      onSnapshot: (snapshot) => {
        batch.flush();
        if (alive) dispatch({ type: "snapshot", snapshot });
      },
      onEvent: (event) => {
        if (!alive) return;
        batch.push(event);
        if (event.type !== "entry") activity.current?.(event);
      },
      onConnection: (connected) => {
        batch.flush();
        if (alive) dispatch({ type: "connection", connected });
      },
    });
    return () => {
      alive = false;
      batch.cancel();
      unsubscribe();
    };
  }, [projectId]);
  return state;
}
