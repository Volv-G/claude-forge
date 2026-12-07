/** Screenshots and app instances (docs/screenshots.md). */

export type ShotTarget = { route: string } | { instance: string; path: string };

export type ShotMeta = {
  id: string;
  created_at: string;
  /** `prime`, `overseer`, `agent:<worker or node>`, or the REST username. */
  by: string;
  /** `run:<id>`, a project id, or `_overseer`. */
  scope: string;
  exec_id?: string;
  turn?: number;
  rest?: boolean;
  target: ShotTarget;
  width: number;
  height: number;
  bytes: number;
  title?: string;
  blocked?: string[];
};

export type AppCwd = "workspace" | "worktree";

/** The project setting `app` (absent fields are defaults). */
export type AppSetting = {
  start?: string;
  ready_path?: string;
  ready_timeout_secs?: number;
  env?: Record<string, string>;
  seed?: string;
  seed_timeout_secs?: number;
  cwd?: AppCwd;
  max_lifetime_mins?: number;
  max_instances?: number;
};

export type AppOwner =
  | { kind: "exec"; run_id: string; exec_id: string }
  | { kind: "chat"; chat_id: string; turn: number }
  | { kind: "rest"; username: string };

export type AppInstance = {
  id: string;
  project: string;
  owner: AppOwner;
  port: number;
  url: string;
  cwd: string;
  status: "starting" | "seeding" | "ready" | "stopped" | "failed";
  reason?: string;
  error?: string;
  started_at: string;
  expires_at: string;
  pid?: number;
  log_url: string;
};
