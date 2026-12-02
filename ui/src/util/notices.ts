import type { LogEntry, NoticeLevel } from "../api/types";

export type NoticeEntry = Extract<LogEntry, { kind: "notice" }>;

export type ChatItem = { type: "entry"; entry: LogEntry } | { type: "group"; runId: string; notices: NoticeEntry[] };

const SEVERITY: Record<NoticeLevel, number> = { info: 0, success: 0, warning: 1, error: 2 };

/** The most severe level in a group (the latest one wins a tie), so a failure is never shown as plain progress. */
export function worstLevel(notices: NoticeEntry[]): NoticeLevel {
  let worst = notices[0].level;
  for (const n of notices) if ((SEVERITY[n.level] ?? 0) >= (SEVERITY[worst] ?? 0)) worst = n.level;
  return worst;
}

/**
 * Collapse consecutive Forge notices of the same run (2 or more) into one group.
 * `agent_init` entries render nothing, so they do not break a streak.
 */
export function groupNotices(entries: LogEntry[]): ChatItem[] {
  const out: ChatItem[] = [];
  let run: NoticeEntry[] = [];
  const flush = () => {
    if (run.length >= 2) out.push({ type: "group", runId: run[0].run_id!, notices: run });
    else for (const n of run) out.push({ type: "entry", entry: n });
    run = [];
  };
  for (const e of entries) {
    if (e.kind === "agent_init") continue;
    if (e.kind === "notice" && e.run_id) {
      if (run.length && run[0].run_id !== e.run_id) flush();
      run.push(e);
    } else {
      flush();
      out.push({ type: "entry", entry: e });
    }
  }
  flush();
  return out;
}
