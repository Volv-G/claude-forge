import { useMemo } from "react";
import type { ChatPins } from "../components/chat/ChatPins";
import { copyText } from "../util/format";
import { absoluteLink, logPins, logRef } from "../util/pins";
import { logMsgHref } from "../util/routes";
import type { ScopePins } from "./useScopePins";

/** The pins of one execution's log entries, shaped like a chat's so the same message menu serves both. */
export function useLogPins(sp: ScopePins, runId: string, execId: string, canPin: boolean, focus: number | null): ChatPins {
  const { pins, pin, unpin } = sp;
  const pinned = useMemo(() => logPins(pins, runId, execId), [pins, runId, execId]);
  return useMemo(
    () => ({
      pinned,
      canPin,
      focus,
      pin: (seq) => pin(logRef(runId, execId, seq)),
      unpin: async (seq) => {
        const p = pinned.get(seq);
        if (p) await unpin(p.id);
      },
      copyLink: (seq) => copyText(absoluteLink(logMsgHref(runId, execId, seq), window.location)),
    }),
    [pinned, canPin, focus, pin, unpin, runId, execId],
  );
}
