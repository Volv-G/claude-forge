import type { LogEntry } from "../api/types";
import { fmtShortTime, fmtTime, toolElapsed, useNow } from "../util/format";

/** Compact time of a log entry: HH:MM (with the date when not today); the full date and time in the tooltip. */
export function Stamp({ ts, className = "muted tiny stamp" }: { ts?: string; className?: string }) {
  if (!ts) return null;
  return (
    <span className={className} title={fmtTime(ts)}>
      {fmtShortTime(ts)}
    </span>
  );
}

/** Duration of a tool call: fixed once the result is in, a live counter until then. */
export function ToolTime({ use, result }: { use: Extract<LogEntry, { kind: "tool_use" }>; result?: Extract<LogEntry, { kind: "tool_result" }> }) {
  const now = useNow(!result);
  const text = toolElapsed(use.ts, result?.ts, now);
  if (!text) return null;
  return (
    <span className="muted tiny tool-time" title={result ? "Time from call to result" : "Running for"}>
      {text}
    </span>
  );
}
