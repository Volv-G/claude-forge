import { useEffect, useReducer, useRef } from "react";
import { subscribeChat } from "../api/client";
import { chatInitial, chatReducer } from "../util/chatReducer";
import type { ChatState } from "../util/chatReducer";
import type { ChatEvent } from "../api/types";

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
    const unsubscribe = subscribeChat(projectId, {
      onSnapshot: (snapshot) => alive && dispatch({ type: "snapshot", snapshot }),
      onEvent: (event) => {
        if (!alive) return;
        dispatch({ type: "event", event });
        if (event.type !== "entry") activity.current?.(event);
      },
      onConnection: (connected) => alive && dispatch({ type: "connection", connected }),
    });
    return () => {
      alive = false;
      unsubscribe();
    };
  }, [projectId]);
  return state;
}
