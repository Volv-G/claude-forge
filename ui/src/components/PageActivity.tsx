import { useEffect, useState } from "react";
import { agentText, ago, anyWorking, eventRows, isActive, type Activity } from "../pages-runtime/activity";

/** Re-render every `ms` (for "3 s ago"). */
export function useTick(ms = 1000): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

/**
 * Header indicators of a page: its target agents (busy / idle / queued), the newest
 * event's delivery status, when an agent last changed the page, and a popover with
 * the last events and their status.
 */
export function PageActivity({ activity }: { activity: Activity }) {
  const now = useTick();
  const [open, setOpen] = useState(false);
  const rows = eventRows(activity, 10);
  const inflight = rows.filter((r) => isActive(r.status)).length;
  const latest = rows[0];
  // Keep the newest event's status visible a few seconds after it ended.
  const recent = latest && (isActive(latest.status) || now - Math.max(latest.at, ...latest.deliveries.map((d) => Date.parse(d.updated) || 0)) < 6000);
  return (
    <div className="pa">
      {activity.agents.map((a) => (
        <span key={a.target} className={`pa-agent ${a.state}`} title={agentText(a)}>
          <span className={`pa-dot${a.state === "working" ? " pulse" : ""}`} />
          {agentText(a)}
        </span>
      ))}
      {recent && (
        <span className={`pa-chip ${latest.status}`} title={latest.type}>
          {latest.type.replace(/^page\./, "")}: {latest.text}
        </span>
      )}
      {activity.lastUpdate != null && <span className="muted tiny pa-upd">updated {ago(activity.lastUpdate, now)}</span>}
      <div className="pa-pop-wrap">
        <button className={`btn small${inflight || anyWorking(activity.agents) ? " pa-live" : ""}`} onClick={() => setOpen((v) => !v)} aria-expanded={open}>
          Activity{inflight ? ` (${inflight})` : ""}
        </button>
        {open && (
          <div className="pa-pop">
            {rows.length === 0 && <div className="muted small">No events yet.</div>}
            {rows.map((r) => (
              <div key={r.id} className="pa-row">
                <span className="mono strong">{r.type}</span>
                <span className={`pa-chip ${r.status}`}>{r.text}</span>
                <span className="muted tiny">{ago(r.at, now)}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
