export type EventSourceKind = "schedule" | "webhook" | "run" | "page" | "question" | "pin" | "backlog" | "improvement" | "manual" | "system";
export type Target = "prime" | { worker: string; worktree?: string };

/** An event on a project's event bus (docs/events.md). */
export interface ForgeEvent {
  id: string;
  project: string;
  ts: string;
  source: { kind: EventSourceKind; id?: string };
  type: string;
  data: unknown;
  actor?: { kind: "user" | "guest" | "agent" | "system"; name: string };
  targets?: Target[];
}

export interface PageSummary {
  id: string;
  title: string;
  current_version: number;
  targets: Target[];
  created_by: string;
  created_at: string;
  updated_at: string;
  /** Path of the public link, relative to the Forge root: `p/<project>/<page>/<secret>`. Only sent to users who may manage pages (operator+); absent for viewers. */
  share_path?: string;
  last_event: string | null;
}

export interface PageDetail extends PageSummary {
  source: string;
  state: unknown;
  versions: { version: number; bytes: number; modified: string | null }[];
}
