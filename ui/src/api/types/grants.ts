// Access grants (docs/design/access-grants.md): requests, grants, the helper's state and Forge's audit records.

export type GrantStatus =
  | "requested"
  | "auto_denied"
  | "withdrawn"
  | "unanswered"
  | "denied"
  | "approved"
  | "applied"
  | "failed"
  | "revoked"
  | "cleaned"
  | "cleanup_incomplete";

export type GrantRisk = "normal" | "elevated" | "dangerous" | "forbidden";
export type GrantMode = "read" | "write";
export type GrantScope = "timed" | "run";
export type RequesterKind = "prime" | "overseer" | "exec" | "user";

export interface GrantRequester {
  kind: RequesterKind;
  project?: string;
  run_id?: string;
  exec_id?: string;
  node?: string;
  role?: string;
  worker?: string;
  user?: string;
}

/** A request and what happened to it (`GET /api/grants`). */
export interface Grant {
  id: string;
  created_at: string;
  requester: GrantRequester;
  access: { kind: "fs_read" | "fs_write"; path: string };
  reason: string;
  ttl_s: number;
  scope: GrantScope;
  risk: GrantRisk;
  pending_until: string;
  resolved_path?: string;
  status: GrantStatus;
  wait: boolean;
  risk_reasons?: string[];
  detail?: string;
  decided_by?: string;
  decided_at?: string;
  duration_s?: number;
  helper_risk?: GrantRisk;
  applied_at?: string;
  expires_at?: string;
  revoke_requested?: string;
  revoked_by?: string;
  ended_at?: string;
  still_accessible?: boolean;
}

/** `GET /api/grant-helper`, also inside the listing. */
export interface HelperStatus {
  paired: boolean;
  connected: boolean;
  /** Unpaired while grants are still being revoked. */
  retiring: boolean;
  last_poll_at?: string | null;
  /** The last helper poll Forge refused (cleared by a verified poll or a new pairing) and why: stale_key, bad_signature, clock_skew, replayed. */
  last_rejected_at?: string | null;
  last_rejected_reason?: string | null;
}

export interface DenyEntry {
  project?: string | null;
  path: string;
  until: string;
}

export interface GrantList {
  grants: Grant[];
  helper: HelperStatus;
  denylist: DenyEntry[];
}

/** One line of Forge's grants log (`GET /api/grants/audit`): `event` plus that event's own fields. */
export interface GrantRecord {
  at: string;
  id?: string;
  event: string;
  reason?: string;
  by?: string;
  detail?: string;
  trigger?: string;
  project?: string | null;
  duration_s?: number;
  resolved_path?: string;
  risk?: GrantRisk;
  request?: Grant;
}

/** `POST /api/grant-helper/pairing`: the key is shown once. */
export interface PairingKey {
  key: string;
  note: string;
}
