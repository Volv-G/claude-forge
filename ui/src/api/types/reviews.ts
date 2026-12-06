// Human reviews (docs/design/human-review.md, docs/projects-api.md "Human reviews"). Mirrors
// crates/forge-engine/src/reviews/model.rs and crates/forge-engine/src/types/review.rs.

/** When a human review step asks a person. */
export type ReviewPolicy = "always" | "until_waived" | "never";

/** Where a resolved policy came from (the most specific level that is set wins). */
export type PolicySource = { kind: "run" } | { kind: "input" } | { kind: "default" } | { kind: "project" } | { kind: "backlog"; id: string };

/** A policy with its source. */
export interface ResolvedPolicy {
  policy: ReviewPolicy;
  source: PolicySource;
}

export type ReviewStatus = "open" | "approved" | "approved_forward" | "changes_requested" | "given_up" | "cancelled";

export type ReviewDecision = "approve" | "approve_forward" | "request_changes" | "give_up";

/** What is under review: the checkout against `base_commit`, or a document. */
export type ReviewSubject =
  | { kind: "change"; workspace: string; worktree?: string; branch?: string; base_commit: string; tree: string }
  | { kind: "document"; workspace: string; path?: string; snapshot: string };

export interface ReviewComment {
  id: string;
  /** Empty: about the review as a whole. */
  path: string;
  line: number;
  side: "head" | "base";
  body: string;
  author: string;
  created_at: string;
  round: number;
}

export interface ChangedFile {
  path: string;
  old_path?: string;
  status: "A" | "M" | "D" | "R" | (string & {});
  binary: boolean;
  additions: number;
  deletions: number;
  symlink: boolean;
}

export interface Review {
  id: string;
  project?: string;
  run_id: string;
  exec_id: string;
  root_run: string;
  backlog_item?: string;
  round: number;
  title: string;
  summary: string;
  subject: ReviewSubject;
  policy: ResolvedPolicy;
  /** The loop can take another request for changes (else only approve or give up). */
  feedback_open: boolean;
  /** Approving lets a backlog item merge. */
  merges: boolean;
  status: ReviewStatus;
  comments: ReviewComment[];
  message?: string;
  /** `tree_changed`: an approval became a request for changes because the files changed. */
  converted?: string;
  question?: string;
  decided_by?: string;
  decided_via?: string;
  created_at: string;
  decided_at?: string;
  /** Lists and the detail: the labels of the decisions it offers. */
  options?: string[];
}

/** An earlier (or the current) round of the same review step. */
export interface ReviewRound {
  id: string;
  round: number;
  status: ReviewStatus;
  message?: string | null;
  comments: ReviewComment[];
  decided_by?: string | null;
}

/** `GET /api/projects/{id}/reviews/{rid}`. */
export interface ReviewDetail extends Review {
  options: string[];
  files: ChangedFile[];
  /** Why `files` is empty although it is a change review. */
  files_error?: string;
  rounds: ReviewRound[];
  local_path: string;
  forge_instance: string;
}

/** The reply of `POST …/reviews/{rid}/decision`. */
export interface DecisionReply {
  review: Review;
  converted?: string | null;
}

/** What `GET /api/runs/{id}` adds to the run (computed by the server). */
export interface RunReviewInfo {
  /** What a review step of this run gets now. */
  review_policy: ResolvedPolicy;
  /** The pipeline or a sub-pipeline has a human_review node. */
  has_review_step: boolean;
  /** The run family's root (where the family's policy is stored). */
  root_run: string;
}
