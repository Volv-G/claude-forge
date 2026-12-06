// Backlogs: a live, editable graph of work items driven by Forge (docs/design/backlog.md).

import type { ReviewPolicy } from "./reviews";

export type BacklogState = "active" | "paused" | "stopped";
/** The stored state plus the two the server derives. */
export type BacklogDerivedState = BacklogState | "idle" | "done";

export type ItemStatus = "queued" | "blocked" | "running" | "waiting_for_human" | "succeeded" | "failed" | "skipped" | "cancelled" | "merging" | "merge_conflict";

export type FailurePolicy = "stop" | "skip" | "ask" | { retry: { max: number; then: FailurePolicy } };
export type MergePolicy = "never" | "on_success" | "ask";
export type DepFail = "wait" | "skip" | "run";

export interface BacklogSettings {
  max_concurrency: number;
  lanes: Record<string, number>;
  on_failure: FailurePolicy;
  merge: MergePolicy;
  base?: string | null;
  budget_usd?: number | null;
  max_worktrees: number;
  keep_open: boolean;
  notify: "all" | "failures" | "none";
  yield_to_interactive: boolean;
  /** A merge that hits rebase conflicts lets the item's role resolve them once before asking (default true). */
  auto_resolve_conflicts?: boolean;
  /** Human review policy of the items' runs; null/absent: the project's. */
  human_review?: ReviewPolicy | null;
}

export type BacklogWork =
  | { pipeline: { name: string; arguments: Record<string, unknown>; context_input?: string | null } }
  | { role: { role: string; prompt: string; outputs?: { name: string; type?: string }[] } };

export type BacklogPlace = "main" | { new_worktree: { role: string; name?: string | null } } | { worktree: { id: string } };

export interface BacklogDep {
  item: string;
  on_fail: DepFail;
}

export interface BacklogAttempt {
  n: number;
  run_id?: string;
  started_at: string;
  ended_at?: string;
  status: "running" | "succeeded" | "failed" | "cancelled" | "interrupted";
  error?: string;
  cost_usd: number;
}

export interface BacklogItem {
  id: string;
  title: string;
  work: BacklogWork;
  place: BacklogPlace;
  deps: BacklogDep[];
  lane?: string | null;
  priority: number;
  position: number;
  on_failure?: FailurePolicy | null;
  merge?: MergePolicy | null;
  success_when?: string | null;
  max_attempts: number;
  status: ItemStatus;
  blocked_by?: string | null;
  attempts: BacklogAttempt[];
  /** Automatic resolutions of merge conflicts (worker runs in the item's worktree); `n` is the attempt being merged. */
  resolutions?: BacklogAttempt[];
  outputs?: unknown;
  summary?: string | null;
  worktree?: string | null;
  question?: string | null;
  created_by: string;
  created_at: string;
  /** Derived by the server: queued with every dependency satisfied. */
  ready?: boolean;
  /** The review (`R3`) the item's run is parked on. */
  awaiting_review?: string | null;
}

export interface LedgerEntry {
  item: string;
  title: string;
  status?: ItemStatus | null;
  summary: string;
  at: string;
  note?: boolean;
}

export interface Backlog {
  id: string;
  project: string;
  title: string;
  state: BacklogState;
  derived_state?: BacklogDerivedState;
  settings: BacklogSettings;
  brief: string;
  items: Record<string, BacklogItem>;
  ledger: LedgerEntry[];
  rev: number;
  spent_usd?: number;
  created_by: string;
  created_at: string;
  updated_at: string;
  warnings?: string[];
}

export interface BacklogSummary {
  id: string;
  title: string;
  state: BacklogDerivedState;
  counts: Record<string, number>;
  cost_usd: number;
  rev: number;
  created_at?: string;
  /** The last change (snapshot or ledger), for the list's order. */
  updated_at?: string;
}

/** What a change returns: the new revision and the items it touched. */
export interface BacklogOutcome {
  rev: number;
  items: string[];
}

/** One change on the event stream: the backlog as it is now and the ids that changed. */
export interface BacklogChange {
  project: string;
  backlog: string;
  rev: number;
  items: string[];
  state: Backlog;
}

/** An item to add; a pipeline (`pipeline` + `arguments`) or a role's turn (`role` + `prompt`). */
export interface BacklogItemInput {
  id?: string;
  title: string;
  pipeline?: string;
  arguments?: Record<string, unknown>;
  role?: string;
  prompt?: string;
  place?: BacklogPlace;
  deps?: (string | BacklogDep)[];
  lane?: string;
  priority?: number;
  on_failure?: FailurePolicy;
  merge?: MergePolicy;
  success_when?: string;
  max_attempts?: number;
}

export interface BacklogItemPatch {
  title?: string;
  priority?: number;
  lane?: string;
  on_failure?: FailurePolicy;
  merge?: MergePolicy;
  success_when?: string;
  max_attempts?: number;
  work?: BacklogWork;
  place?: BacklogPlace;
  deps?: { set?: BacklogDep[]; add?: BacklogDep[]; remove?: string[] };
}

export type BacklogItemAction = "cancel" | "retry" | "skip" | "merge" | "keep";

export interface BacklogLogLine {
  rev: number;
  ts: string;
  actor: string;
  op: string;
  item?: string;
  detail?: string;
}
