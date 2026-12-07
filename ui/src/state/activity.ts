import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { Activity } from "../util/activity";

const POLL_MS = 5000;

// One shared poll for every subscriber (the top bar's activity dot and the Projects badge).
let current: Activity | null = null;
const listeners = new Set<(a: Activity | null) => void>();
let timer: ReturnType<typeof setInterval> | undefined;

function load() {
  api
    .activity()
    .then((v) => {
      current = v;
      for (const l of listeners) l(v);
    })
    .catch(() => {});
}

function start() {
  if (timer || document.hidden || listeners.size === 0) return;
  load();
  timer = setInterval(load, POLL_MS);
}

function stop() {
  if (timer) clearInterval(timer);
  timer = undefined;
}

function onVisibility() {
  if (document.hidden) stop();
  else start();
}

/** The global activity snapshot (`GET /api/activity`), polled every 5 s while the tab is visible and anyone listens. */
export function useActivity(): Activity | null {
  const [a, setA] = useState<Activity | null>(current);
  useEffect(() => {
    listeners.add(setA);
    if (listeners.size === 1) document.addEventListener("visibilitychange", onVisibility);
    start();
    return () => {
      listeners.delete(setA);
      if (listeners.size === 0) {
        stop();
        document.removeEventListener("visibilitychange", onVisibility);
      }
    };
  }, []);
  return a;
}
