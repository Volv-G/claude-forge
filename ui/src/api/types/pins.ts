/** Pinned resources (docs/design/pins.md). */
export type PinTarget =
  | { kind: "chat_message"; chat: string; seq: number; ts?: string }
  | {
      kind: "github";
      url: string;
      owner: string;
      repo: string;
      entity: "repo" | "issue" | "pr" | "commit" | "discussion" | "file" | "dir" | "release";
      number?: number;
      sha?: string;
      ref?: string;
      path?: string;
      lines?: [number, number];
    }
  | { kind: "url"; url: string }
  | { kind: "run"; run_id: string }
  | { kind: "execution"; run_id: string; exec_id: string }
  | { kind: "log_entry"; run_id: string; exec_id: string; seq: number; ts?: string }
  | { kind: "page"; project: string; page_id: string }
  | { kind: "note"; project?: string; note_id: string; scope: "project" | "global" }
  /** A workspace-relative path, or an absolute one inside an allowed root. */
  | { kind: "file"; project: string; path: string; lines?: [number, number]; rev?: string }
  | { kind: "question"; scope: string; question_id: string }
  /** A stored screenshot; `scope`: `run:<id>`, a project id or `_overseer` (docs/screenshots.md). */
  | { kind: "screenshot"; scope: string; shot_id: string };

export type PinKind = PinTarget["kind"];

/** What GitHub said about the target (UI-only text: never shown to agents' prompts). */
export interface PinMeta {
  title?: string;
  state?: string;
  fetched_at?: string;
  error?: string;
}

/** Live facts of the target; fields depend on the kind. */
export interface PinResolved {
  kind?: string;
  author?: string;
  excerpt?: string;
  pipeline?: string;
  label?: string | null;
  status?: string;
  node?: string;
  worker?: string | null;
  started_at?: string;
  finished_at?: string | null;
  /** Page and note title (live). */
  title?: string;
  /** Screenshot size and who took it. */
  width?: number;
  height?: number;
  by?: string;
  /** File pins: `ok`, `missing` or `not_allowed`, checked on every read (docs/design/pins.md "File pins"). */
  path?: string;
  name?: string;
  is_dir?: boolean;
  size?: number;
  mime?: string;
  /** `inline` opens in the browser tab, `download` is sent as a file. */
  preview?: "inline" | "download";
  message?: string;
}

export interface PinView {
  id: string;
  target: PinTarget;
  title: string;
  note?: string;
  labels: string[];
  pinned_by: { kind: "user" | "guest" | "agent" | "system"; name: string };
  pinned_at: string;
  updated_at: string;
  meta?: PinMeta;
  /** The hash route (or external URL) that opens the target. */
  href: string;
  missing: boolean;
  resolved: PinResolved;
}

/** Whose list: a project's, or the overseer's. */
export type PinScope = { project: string } | "overseer";
