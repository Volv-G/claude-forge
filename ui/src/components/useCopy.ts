import { useEffect, useRef, useState } from "react";
import { copyToClipboard } from "../util/codeCopy.ts";

export type CopyState = "idle" | "done" | "error";

/** Copy `text` on demand; `state` is "done"/"error" for a moment afterwards. */
export function useCopy(): [CopyState, (text: string) => void] {
  const [state, setState] = useState<CopyState>("idle");
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const copy = (text: string) => {
    void copyToClipboard(text).then((ok) => {
      setState(ok ? "done" : "error");
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setState("idle"), ok ? 1400 : 2500);
    });
  };
  return [state, copy];
}
