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
  /** Files of a page event (a snapshot; they may have been deleted since). */
  files?: { label: string; id: string; name: string; size: number; media_type: string }[];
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
  versions: { version: number; bytes: number; modified: string   /** Files uploaded through the page and what it may still upload; operator+ only. */
  attachments?: PageAttachment[];
  attachment_limits?: PageLimits;
| null }[];
}

/** A file uploaded through a page, as the page details list it (never a path). */
export interface PageAttachment {
  id: string;
  name: string;
  size: number;
  media_type: string;
  kind: import("../../util/attachments").FileKind;
  uploaded_by: string;
  uploaded_at: string;
  /** An agent has received it in an event. */
  sent: boolean;
}

/** What a page may still upload (`attachment_limits`; also `limits` of the upload routes). */
export type PageLimits = import("../../util/pageHost").PageLimits;
