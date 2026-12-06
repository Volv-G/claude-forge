import test from "node:test";
import assert from "node:assert/strict";
import type { BacklogItem, Execution, ResolvedPolicy, Review } from "../src/api/types/index.ts";
import {
  NO_STEP_TEXT,
  RUN_POLICY_CHOICES,
  backlogPolicy,
  decisionErrorText,
  decisionReplyText,
  execOfReview,
  fileStatusLabel,
  itemReview,
  missingReviewStep,
  openReviewExec,
  policyChipText,
  policyOfSelect,
  policySelectValue,
  projectPolicyPatch,
  reviewDecisions,
  reviewHref,
  runOverride,
  sourceLabel,
  waitingText,
} from "../src/util/reviews.ts";
import { parseRoute } from "../src/util/routes.ts";

function exec(id: string, extra: Partial<Execution> = {}): Execution {
  return { id, node_id: id.split("#")[0], name: id, kind: "task", status: "succeeded", depends_on: [], inputs: {}, outputs: {}, attempt: 1, max_attempts: 1, ...extra };
}

const pol = (policy: ResolvedPolicy["policy"], source: ResolvedPolicy["source"]): ResolvedPolicy => ({ policy, source });

test("the policy chip names the policy and where it comes from", () => {
  assert.equal(policyChipText(pol("until_waived", { kind: "backlog", id: "main" })), "Human review: until waived · backlog main");
  assert.equal(policyChipText(pol("always", { kind: "run" })), "Human review: always · this run");
  assert.equal(policyChipText(pol("never", { kind: "default" })), "Human review: never · default");
  assert.equal(sourceLabel({ kind: "input" }), "the run's input");
  assert.equal(sourceLabel({ kind: "project" }), "the project");
});

test("a policy that asks in a pipeline without a review step is flagged", () => {
  assert.equal(NO_STEP_TEXT, "no human review step in this pipeline");
  assert.equal(missingReviewStep(pol("always", { kind: "project" }), false), true);
  assert.equal(missingReviewStep(pol("until_waived", { kind: "run" }), false), true);
  assert.equal(missingReviewStep(pol("until_waived", { kind: "run" }), true), false);
  // `never` never asks, so a missing step doesn't matter.
  assert.equal(missingReviewStep(pol("never", { kind: "default" }), false), false);
});

test("the run waits for the review of its running, waiting review step", () => {
  const execs = Object.fromEntries(
    [
      exec("code#1", { kind: "agent", status: "running" }),
      exec("human#1", { kind: "human_review", status: "succeeded", review: "R1" }),
      exec("human#2", { kind: "human_review", status: "running", awaiting_human: true, review: "R3", started_at: "2026-12-06T10:00:00Z" }),
    ].map((e) => [e.id, e]),
  );
  const open = openReviewExec(execs);
  assert.equal(open?.id, "human#2");
  assert.equal(waitingText(open!.review!), "waiting for review R3");
  assert.equal(openReviewExec({ a: exec("human#1", { kind: "human_review", status: "succeeded", review: "R1" }) }), undefined);
  // `?review=R1` finds the decided step too.
  assert.equal(execOfReview(execs, "R1")?.id, "human#1");
  assert.equal(execOfReview(execs, "R9"), undefined);
});

test("the policy menu marks only the family's own setting", () => {
  assert.equal(runOverride(pol("always", { kind: "run" })), "always");
  assert.equal(runOverride(pol("always", { kind: "project" })), null);
  assert.deepEqual(
    RUN_POLICY_CHOICES.map((c) => c.value),
    ["always", "until_waived", "never", null],
  );
});

function review(extra: Partial<Review>): Review {
  return {
    id: "R3",
    run_id: "r1",
    exec_id: "human#1",
    root_run: "r1",
    round: 1,
    title: "t",
    summary: "",
    subject: { kind: "change", workspace: "w", base_commit: "abc", tree: "t" },
    policy: pol("always", { kind: "project" }),
    feedback_open: true,
    merges: false,
    status: "open",
    comments: [],
    created_at: "2026-12-06T10:00:00Z",
    ...extra,
  };
}

const decisions = (r: Review) => reviewDecisions(r).map((b) => `${b.decision}:${b.label}`);

test("an open review offers approve and request changes while the loop takes feedback", () => {
  assert.deepEqual(decisions(review({})), ["approve:Approve", "request_changes:Request changes"]);
});

test("without a feedback budget it offers give up instead of request changes", () => {
  assert.deepEqual(decisions(review({ feedback_open: false })), ["approve:Approve", "give_up:Give up"]);
});

test("a merging approval says so", () => {
  assert.deepEqual(decisions(review({ merges: true })), ["approve:Approve (merges)", "request_changes:Request changes"]);
  assert.deepEqual(decisions(review({ merges: true, feedback_open: false })), ["approve:Approve (merges)", "give_up:Give up"]);
});

test("until_waived adds approve going forward, labelled from the API's options", () => {
  const base = { policy: pol("until_waived", { kind: "backlog", id: "main" }) };
  assert.deepEqual(decisions(review(base)), ["approve:Approve", "approve_forward:Approve going forward", "request_changes:Request changes"]);
  const options = ["Approve (merges)", "Approve — no more reviews for backlog `main`", "Give up"];
  assert.deepEqual(decisions(review({ ...base, merges: true, feedback_open: false, options })), [
    "approve:Approve (merges)",
    "approve_forward:Approve — no more reviews for backlog `main`",
    "give_up:Give up",
  ]);
  // Options that don't line up are ignored.
  assert.deepEqual(decisions(review({ options: ["x"] })), ["approve:Approve", "request_changes:Request changes"]);
});

test("a decided or cancelled review offers nothing", () => {
  for (const status of ["approved", "approved_forward", "changes_requested", "given_up", "cancelled"] as const) {
    assert.deepEqual(reviewDecisions(review({ status })), [], status);
  }
});

test("decision replies and errors read for people", () => {
  assert.equal(decisionReplyText({ converted: "tree_changed", review: { status: "changes_requested" } }), "Your edits were sent back for review, build and tests");
  assert.equal(decisionReplyText({ converted: null, review: { status: "approved" } }), null);
  assert.equal(decisionErrorText({ message: "the files changed", code: "tree_changed_no_budget" }), "the files changed (revert your edits or give up)");
  assert.equal(decisionErrorText({ message: "not offered", code: "not_offered" }), "not offered");
  assert.match(decisionErrorText({ message: "decided", code: "not_open" }), /decided already/);
  assert.equal(decisionErrorText(null), "The decision failed.");
  assert.equal(fileStatusLabel("A"), "added");
  assert.equal(fileStatusLabel("X"), "X");
});

test("the backlog's policy: its own, else the project's, else never", () => {
  assert.deepEqual(backlogPolicy("always", "never", "main"), pol("always", { kind: "backlog", id: "main" }));
  assert.deepEqual(backlogPolicy(null, "until_waived", "main"), pol("until_waived", { kind: "project" }));
  assert.deepEqual(backlogPolicy(undefined, null, "main"), pol("never", { kind: "default" }));
  assert.equal(policyChipText(backlogPolicy(null, "until_waived", "main")), "Human review: until waived · the project");
});

test("the backlog settings select maps inherit to null", () => {
  assert.equal(policySelectValue(null), "inherit");
  assert.equal(policySelectValue(undefined), "inherit");
  assert.equal(policySelectValue("until_waived"), "until_waived");
  assert.equal(policyOfSelect("inherit"), null);
  assert.equal(policyOfSelect("always"), "always");
  assert.equal(policyOfSelect("until_waived"), "until_waived");
  assert.equal(policyOfSelect("never"), "never");
  // The project's PATCH clears with "".
  assert.equal(projectPolicyPatch("inherit"), "");
  assert.equal(projectPolicyPatch("never"), "never");
});

test("a backlog item parked on a review links to it in its run", () => {
  const item = { awaiting_review: "R3", attempts: [{ n: 1, run_id: "old", started_at: "", status: "failed", cost_usd: 0 }, { n: 2, run_id: "r 2", started_at: "", status: "running", cost_usd: 0 }] } as Pick<BacklogItem, "awaiting_review" | "attempts">;
  const r = itemReview(item);
  assert.equal(r?.text, "waiting for review R3");
  assert.equal(r?.href, "#/runs/r%202?review=R3");
  assert.deepEqual(parseRoute(r!.href!).route, { kind: "run", runId: "r 2", focus: null, exec: null, msg: null, review: "R3" });
  assert.equal(itemReview({ ...item, awaiting_review: null }), null);
  assert.deepEqual(itemReview({ awaiting_review: "R1", attempts: [] }), { text: "waiting for review R1", href: null });
});

test("review links open the run page, also under the project path", () => {
  assert.equal(reviewHref("r1", "R3"), "#/runs/r1?review=R3");
  const p = parseRoute("#/projects/demo/runs/r1?review=R3");
  assert.deepEqual(p.route, { kind: "run", runId: "r1", focus: null, exec: null, msg: null, review: "R3" });
  assert.equal(p.section, "runs");
});
