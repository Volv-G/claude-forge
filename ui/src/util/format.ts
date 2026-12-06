import { useEffect, useState } from "react";
import type { ExecKind, ExecStatus, Execution, Run, RunStatus } from "../api/types";

export function fmtDuration(ms: number): string {
  if (!isFinite(ms) || ms < 0) return "–";
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${String(m % 60).padStart(2, "0")}m`;
}

export function elapsed(start?: string, end?: string, now: number = Date.now()): string {
  if (!start) return "–";
  const a = Date.parse(start);
  const b = end ? Date.parse(end) : now;
  return fmtDuration(b - a);
}

export function fmtCost(usd: number | undefined | null): string {
  if (!usd) return "$0";
  if (usd < 0.01) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
}

export function fmtTime(iso?: string): string {
  if (!iso) return "–";
  const d = new Date(iso);
  return d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/** Compact time for phones: "16:14" today, "Dec 1 16:14" otherwise (the full date goes in a tooltip). */
export function fmtShortTime(iso?: string, now: Date = new Date()): string {
  if (!iso) return "–";
  const d = new Date(iso);
  const t = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === now.toDateString()) return t;
  return `${d.toLocaleDateString(undefined, { month: "short", day: "numeric" })} ${t}`;
}

export function fmtRelative(iso?: string, now: number = Date.now()): string {
  if (!iso) return "–";
  const diff = now - Date.parse(iso);
  if (diff < 0) return "just now";
  const s = Math.floor(diff / 1000);
  if (s < 45) return `${s}s ago`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  return fmtTime(iso);
}

export const KIND_LABEL: Record<ExecKind, string> = {
  pipeline: "PIPELINE",
  task: "TASK",
  agent: "AGENT",
  graph: "GRAPH",
  loop: "LOOP",
  iteration: "ITER",
  if: "IF",
  any: "ANY",
  human_review: "HUMAN REVIEW",
  subpipeline: "SUB-PIPELINE",
  legacy: "OLD",
};

export const KIND_ICON: Record<ExecKind, string> = {
  pipeline: "▣",
  task: "⚙",
  agent: "✦",
  graph: "▦",
  loop: "⟳",
  iteration: "↻",
  if: "◇",
  any: "⤓",
  /** Shown as a person glyph (`PersonGlyph`) where a component can render one. */
  human_review: "",
  subpipeline: "⧉",
  legacy: "▦",
};

export const STATUS_ICON: Record<ExecStatus | RunStatus, string> = {
  pending: "○",
  running: "◐",
  succeeded: "✓",
  failed: "✕",
  skipped: "⤼",
  cancelled: "⊘",
  superseded: "⇉",
};

export function isContainer(e: Execution): boolean {
  return e.kind === "graph" || e.kind === "loop" || e.kind === "iteration" || e.kind === "pipeline";
}

/** Direct children of an execution, in map (creation) order. */
export function childrenOf(run: Run, parentId: string): Execution[] {
  return Object.values(run.executions).filter((e) => e.parent === parentId);
}

/** Chain of executions from root down to (and including) `id`. */
export function ancestry(run: Run, id: string): Execution[] {
  const out: Execution[] = [];
  let cur: Execution | undefined = run.executions[id];
  let guard = 0;
  while (cur && guard++ < 100) {
    out.unshift(cur);
    cur = cur.parent ? run.executions[cur.parent] : undefined;
  }
  return out;
}

/** Ticks every `ms` while `active`, so durations of running things update. */
export function useNow(active: boolean, ms = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [active, ms]);
  return active ? now : Date.now();
}

export function copyText(text: string) {
  void navigator.clipboard?.writeText(text).catch(() => {});
}

/** Time a tool call took: call → result, or call → `now` while it is still running. "–" when unknown. */
export function toolElapsed(useTs?: string, resultTs?: string, now: number = Date.now()): string {
  if (!useTs) return "";
  const a = Date.parse(useTs);
  const b = resultTs ? Date.parse(resultTs) : now;
  if (!isFinite(a) || !isFinite(b)) return "";
  // Clock skew between call and `now` must not show a negative counter.
  return fmtDuration(Math.max(0, b - a));
}
