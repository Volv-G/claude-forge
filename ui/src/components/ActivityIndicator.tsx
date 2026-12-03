import { useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { activityItems, type Activity } from "../util/activity";
import { navigate } from "../util/format";

const POLL_MS = 5000;
const ICON = { run: "▶", worker: "⚙", prime: "◆", overseer: "◈" } as const;

/** Polls the global activity snapshot, every 5 s and only while the tab is visible. */
function useActivity(): Activity | null {
  const [a, setA] = useState<Activity | null>(null);
  useEffect(() => {
    let alive = true;
    let timer: ReturnType<typeof setInterval> | undefined;
    const load = () => {
      api.activity()
        .then((v) => alive && setA(v))
        .catch(() => {});
    };
    const start = () => {
      if (timer || document.hidden) return;
      load();
      timer = setInterval(load, POLL_MS);
    };
    const stop = () => {
      if (timer) clearInterval(timer);
      timer = undefined;
    };
    const onVis = () => (document.hidden ? stop() : start());
    start();
    document.addEventListener("visibilitychange", onVis);
    return () => {
      alive = false;
      stop();
      document.removeEventListener("visibilitychange", onVis);
    };
  }, []);
  return a;
}

/** Top-bar dot: pulses with a count while anything works (dim when idle); click lists what, linking to each. */
export function ActivityIndicator() {
  const items = activityItems(useActivity());
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent | TouchEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    document.addEventListener("mousedown", onDown);
    document.addEventListener("touchstart", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("touchstart", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);
  const n = items.length;
  return (
    <div className="activity" ref={ref}>
      <button className={`activity-btn ${n ? "on" : ""}`} onClick={() => setOpen((v) => !v)} title={n ? `${n} working` : "Nothing is working"} aria-label={n ? `${n} working` : "Nothing is working"}>
        <span className="activity-dot" />
        {n > 0 && <span className="activity-count">{n}</span>}
      </button>
      {open && (
        <div className="menu activity-pop">
          {n === 0 && <div className="muted small activity-empty">Nothing is working right now.</div>}
          {items.map((it) => (
            <a
              key={it.key}
              className="menu-item activity-item"
              href={it.href}
              onClick={() => {
                setOpen(false);
                navigate(it.href);
              }}
            >
              <span className="activity-ico">{ICON[it.kind]}</span>
              <span className="activity-text">
                <span>{it.title}</span>
                {it.sub && <span className="muted tiny">{it.sub}</span>}
              </span>
            </a>
          ))}
        </div>
      )}
    </div>
  );
}
