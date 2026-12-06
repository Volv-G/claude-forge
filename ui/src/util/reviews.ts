/**
 * Human reviews in the UI (docs/design/human-review.md 9.4): the policy chip of the run and
 * backlog views, the review a run waits for, the decisions a review offers and how their
 * replies and errors read, and the policy selects of the backlog and project settings.
 */
import type { BacklogItem, DecisionReply, Execution, PolicySource, ResolvedPolicy, Review, ReviewDecision, ReviewPolicy, ReviewStatus } from "../api/types";
import { runHref } from "./routes.ts";

export const POLICY_LABEL: Record<ReviewPolicy, string> = { always: "always", until_waived: "until waived", never: "never" };

/** Where a policy comes from, as the chip says it. */
export function sourceLabel(s: PolicySource): string {
  switch (s.kind) {
    case "run":
      return "this run";
    case "input":
      return "the run's input";
    case "backlog":
      return `backlog ${s.id}`;
    case "project":
      return "the project";
    default:
      return "default";
  }
}

/** "Human review: until waived · backlog main". */
export function policyChipText(p: ResolvedPolicy): string {
  return `Human review: ${POLICY_LABEL[p.policy] ?? p.policy} · ${sourceLabel(p.source)}`;
}

export const NO_STEP_TEXT = "no human review step in this pipeline";

/** A policy that asks, but the pipeline has nowhere to ask (a project's own copy of a pipeline). */
export function missingReviewStep(p: ResolvedPolicy, hasReviewStep: boolean): boolean {
  return p.policy !== "never" && !hasReviewStep;
}

export function waitingText(reviewId: string): string {
  return `waiting for review ${reviewId}`;
}

/** The review step of the run that waits for a decision now (the latest, if several do). */
export function openReviewExec(executions: Record<string, Execution>): Execution | undefined {
  const open = Object.values(executions).filter((e) => e.kind === "human_review" && e.awaiting_human && e.review && e.status === "running");
  open.sort((a, b) => (a.started_at ?? "").localeCompare(b.started_at ?? ""));
  return open[open.length - 1];
}

/** The execution that opened review `rid` (the run view's `?review=R3`). */
export function execOfReview(executions: Record<string, Execution>, rid: string): Execution | undefined {
  return Object.values(executions).find((e) => e.kind === "human_review" && e.review === rid);
}

/** The run view's link to a review: its run with the review step selected. */
export function reviewHref(runId: string, reviewId: string): string {
  return `${runHref(runId)}?review=${encodeURIComponent(reviewId)}`;
}

/** The choices of the run view's policy menu; `null` inherits (clears the family's override). */
export const RUN_POLICY_CHOICES: { value: ReviewPolicy | null; text: string }[] = [
  { value: "always", text: "Always ask" },
  { value: "until_waived", text: "Ask until waived" },
  { value: "never", text: "Never ask" },
  { value: null, text: "Inherit (backlog, project or default)" },
];

/** The family's own setting (the menu marks it): only a policy that comes from the run is set there. */
export function runOverride(p: ResolvedPolicy): ReviewPolicy | null {
  return p.source.kind === "run" ? p.policy : null;
}

export const REVIEW_STATUS_LABEL: Record<ReviewStatus, string> = {
  open: "open",
  approved: "approved",
  approved_forward: "approved going forward",
  changes_requested: "changes requested",
  given_up: "given up",
  cancelled: "cancelled",
};

const FILE_STATUS: Record<string, string> = { A: "added", M: "modified", D: "deleted", R: "renamed" };

export function fileStatusLabel(status: string): string {
  return FILE_STATUS[status] ?? status;
}

export interface DecisionButton {
  decision: ReviewDecision;
  label: string;
}

/**
 * The decisions an open review offers, in the order of its question: approve, approve going forward
 * (only `until_waived`), then request changes (while the loop can take it) or give up. The labels
 * are the API's `options` when they line up, so they read like the question.
 */
export function reviewDecisions(r: Pick<Review, "status" | "policy" | "feedback_open" | "merges" | "options">): DecisionButton[] {
  if (r.status !== "open") return [];
  const list: DecisionButton[] = [{ decision: "approve", label: r.merges ? "Approve (merges)" : "Approve" }];
  if (r.policy.policy === "until_waived") list.push({ decision: "approve_forward", label: "Approve going forward" });
  list.push(r.feedback_open ? { decision: "request_changes", label: "Request changes" } : { decision: "give_up", label: "Give up" });
  const opts = r.options;
  if (opts && opts.length === list.length) list.forEach((b, i) => (b.label = opts[i] || b.label));
  return list;
}

/** What the reply of a decision says beyond the new status. */
export function decisionReplyText(reply: Pick<DecisionReply, "converted"> & { review: Pick<Review, "status" | "converted"> }): string | null {
  const converted = reply.converted ?? reply.review.converted;
  if (converted === "tree_changed") return "Your edits were sent back for review, build and tests";
  return null;
}

/** A failed decision: the API's text, plus what to do for the codes that need it. */
export function decisionErrorText(e: { message?: string; code?: string } | null | undefined): string {
  const msg = e?.message || "The decision failed.";
  switch (e?.code) {
    case "tree_changed_no_budget":
      return `${msg} (revert your edits or give up)`;
    case "not_open":
      return `${msg} (it was decided already)`;
    default:
      return msg;
  }
}

/** The policy a backlog's runs get when nothing more specific is set: its own, else the project's, else never. */
export function backlogPolicy(own: ReviewPolicy | null | undefined, project: ReviewPolicy | null | undefined, backlogId: string): ResolvedPolicy {
  if (own) return { policy: own, source: { kind: "backlog", id: backlogId } };
  if (project) return { policy: project, source: { kind: "project" } };
  return { policy: "never", source: { kind: "default" } };
}

/** A policy select's value: `inherit` stands for "not set here". */
export function policySelectValue(p: ReviewPolicy | null | undefined): string {
  return p ?? "inherit";
}

/** The backlog settings' `human_review` of a select value (`null` inherits the project's). */
export function policyOfSelect(v: string): ReviewPolicy | null {
  return v === "always" || v === "until_waived" || v === "never" ? v : null;
}

/** The project PATCH's `human_review` of a select value (`""` clears it: the default, never). */
export function projectPolicyPatch(v: string): ReviewPolicy | "" {
  return policyOfSelect(v) ?? "";
}

/** A backlog item parked on a review: its text and the link to the review in its run. */
export function itemReview(item: Pick<BacklogItem, "awaiting_review" | "attempts">): { text: string; href: string | null } | null {
  const rid = item.awaiting_review;
  if (!rid) return null;
  const run = item.attempts[item.attempts.length - 1]?.run_id;
  return { text: waitingText(rid), href: run ? reviewHref(run, rid) : null };
}
