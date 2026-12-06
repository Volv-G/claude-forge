// The Forge-wide Claude usage hold (docs/design/usage-limits.md).

export type LimitScope = "five_hour" | "weekly" | "weekly_opus" | "weekly_sonnet" | "other";

export interface HitBy {
  project?: string;
  run_id?: string;
  exec_id?: string;
  /** A chat: a project id (Prime) or the overseer. */
  chat?: string;
}

export interface UsageHold {
  since: string;
  /** When agent sessions may start again (one probe first). */
  until: string;
  reason: "limit" | "manual";
  resets_at?: string;
  scope?: LimitScope;
  /** The IANA zone the CLI named. */
  tz?: string;
  /** The CLI's text, or the manual note. */
  message: string;
  /** Manual holds: the user. */
  by?: string;
  hit_by?: HitBy;
  failed_probes: number;
}

/** `GET /api/usage-hold`. */
export interface HoldView {
  hold: UsageHold | null;
  /** One agent session is checking whether the limit has reset. */
  probing: boolean;
  /** `until` has passed and no probe is out: the next agent session probes. */
  lapsed: boolean;
  waiting: { agent_nodes: number; chats: number };
  summary?: string;
}

/** An agent node waiting for the hold (`Execution.usage_wait`). */
export interface UsageWait {
  since: string;
  until: string;
  session_id?: string;
  cumulative_cost_usd?: number;
}
