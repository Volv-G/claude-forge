/** Improvement reports of the self-improvement analysis (docs/design/self-improvement.md section 5). */

export type ProposalStatus = "proposed" | "approved" | "rejected" | "applied" | "apply_failed" | "reverted" | "superseded";

/** One line of the report list. */
export interface ReportSummary {
  id: string;
  created_at: string;
  findings: number;
  proposals: number;
  /** Proposals still waiting for a decision. */
  open: number;
  question?: { scope: string; id: string };
}

export interface Savings {
  usd_per_week: number;
  minutes_per_week: number;
  /** How the numbers were obtained. */
  basis: string;
}

export interface ReportFinding {
  rank: number;
  title: string;
  kind: string;
  /** Deep links (`#/runs/<run>?exec=<exec>`, `#/projects/<id>/agents/<role>`). */
  evidence: string[];
  metrics?: Record<string, number>;
  savings?: Savings | null;
  confidence: number;
  explanation: string;
}

/** What a proposal changes (tagged by `kind`; role names are the project's roles). */
export type Change =
  | { kind: "role_extras"; role: string; extras: string }
  | { kind: "role_model"; role: string; model?: string | null; effort?: string | null }
  | { kind: "type_default"; type: string; model?: string | null; effort?: string | null }
  | { kind: "prime_model"; model?: string | null; effort?: string | null }
  | { kind: "worker_context"; text: string }
  | { kind: "pipeline"; name: string; yaml: string }
  | { kind: "setting"; field: string; value: unknown }
  | { kind: "advice"; text: string };

/** The value of the target at some moment (at submit, or what an apply wrote). */
export type Captured =
  | { kind: "none" }
  | { kind: "role_extras"; extras: string }
  | { kind: "model"; model?: string | null; effort?: string | null }
  | { kind: "text"; text?: string | null }
  | { kind: "pipeline"; text?: string | null; built_in: boolean }
  | { kind: "setting"; value: unknown };

export interface Expected {
  subject: string;
  metric: string;
  direction: string;
  estimate: string;
}

export interface Proposal {
  id: string;
  finding: number;
  project: string;
  title: string;
  rationale: string;
  change: Change;
  risk: string;
  expected?: Expected;
  status: ProposalStatus;
  captured: Captured;
  before?: Captured | null;
  written?: Captured | null;
  creates_project_copy?: boolean;
  error?: string | null;
  decided_by?: string;
  decided_at?: string;
  applied_at?: string;
  /** Before/after of an applied proposal (step A7). */
  measurement?: { measured_at: string; summary: Record<string, unknown> } | null;
}

export interface ImprovementReport {
  id: string;
  /** A project id, or `all`. */
  scope: string;
  window: [string, string];
  run_id: string;
  created_at: string;
  /** What the analysis itself cost. */
  cost_usd: number;
  headline: Record<string, unknown> | null;
  findings: ReportFinding[];
  proposals: Proposal[];
  question?: { scope: string; id: string };
}

export type ProposalAction = "approve" | "reject" | "revert";
