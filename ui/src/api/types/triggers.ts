export type TriggerSource =
  | { kind: "schedule"; cron?: string; every?: string; timezone?: string; timezone_effective?: string }
  | { kind: "webhook"; secret?: string; github_secret?: string }
  | { kind: "event"; type: string; source_kind?: string; source_id?: string; where?: { path: string; equals: unknown }[] }
  | { kind: "manual" };

export type TriggerTarget =
  | { kind: "run"; pipeline: string; arguments?: Record<string, unknown>; worktree?: string | null; label?: string | null }
  | { kind: "prime"; message: string }
  | { kind: "worker"; name: string; worktree?: string | null; message: string };

export interface TriggerOutcome {
  status: "started" | "delivered" | "queued" | "skipped" | "failed";
  run_id?: string;
  reason?: string;
}

export interface Trigger {
  id: string;
  name: string;
  enabled: boolean;
  source: TriggerSource;
  target: TriggerTarget;
  overlap: "skip" | "queue" | "parallel";
  caps: { max_firings_per_day?: number; max_cost_usd_per_day?: number };
  created_by?: string;
  created_at: string;
  last_fired_at?: string;
  last_result?: TriggerOutcome;
  /** Schedules: the next fire time (null when paused). */
  next_fire?: string | null;
  /** Webhooks: `hooks/<project>/<id>`, relative to the app root. */
  webhook_path?: string;
  project?: string;
}

/** What the editor sends (create) or changes (update). */
export type TriggerInput = Partial<Pick<Trigger, "name" | "enabled" | "source" | "target" | "overlap" | "caps">>;

export interface TriggerHistoryEntry {
  at: string;
  source: { kind?: string; [k: string]: unknown };
  outcome: TriggerOutcome;
}
