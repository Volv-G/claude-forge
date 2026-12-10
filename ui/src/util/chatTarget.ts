import type { Project } from "../api/types";

/** What the chat panel talks to: a project's Prime or the overseer. */
export interface ChatTarget {
  /** The chat id (the project id, or the overseer's pseudo project id). */
  id: string;
  name: string;
  kind: "project" | "overseer";
  archived: boolean;
  paused: boolean;
  /** Who answers: "Prime" or "the overseer". */
  who: string;
  /** Prime's status line of the project (shown in the header); none for the overseer. */
  statusLine?: string;
  /** Workers busy now (projects only). */
  busyWorkers?: number;
}

export function projectTarget(p: Pick<Project, "id" | "name" | "archived_at" | "paused_at" | "status"> & Partial<Pick<Project, "workers">>): ChatTarget {
  const busyWorkers = Object.values(p.workers ?? {}).reduce((n, w) => n + Object.values(w.instances ?? {}).filter((i) => i.busy).length, 0);
  return { id: p.id, name: p.name, kind: "project", archived: !!p.archived_at, paused: !!p.paused_at, who: "Prime", statusLine: p.status, busyWorkers };
}
