import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { Execution, ReviewDecision, ReviewDetail, ReviewPolicy, RunReviewInfo } from "../api/types";
import { KV, Section } from "./common";
import { Markdown } from "./Markdown";
import { RowMenu } from "./ui/RowMenu";
import { PersonGlyph } from "./ui/PersonGlyph";
import { fmtRelative } from "../util/format";
import {
  NO_STEP_TEXT,
  POLICY_LABEL,
  REVIEW_STATUS_LABEL,
  RUN_POLICY_CHOICES,
  decisionErrorText,
  decisionReplyText,
  fileStatusLabel,
  missingReviewStep,
  policyChipText,
  reviewDecisions,
  runOverride,
  sourceLabel,
  waitingText,
} from "../util/reviews";
import "./review.css";

/**
 * The run view's human review chip: the policy a review step of this run gets and where it comes
 * from, a warning when the pipeline has no review step to ask in, the review the run waits for,
 * and (operators) a menu that sets the run family's policy.
 */
export function RunReviewChip({
  info,
  waiting,
  parked,
  canControl,
  onSet,
  onOpenReview,
}: {
  info: RunReviewInfo;
  /** The review step waiting for a decision now. */
  waiting?: Execution;
  parked: boolean;
  canControl: boolean;
  onSet: (policy: ReviewPolicy | null) => void;
  onOpenReview: (exec: Execution) => void;
}) {
  const p = info.review_policy;
  const own = runOverride(p);
  return (
    <span className="review-chip">
      <span className="tag tag-review" title={`What a human review step of this run gets now (from ${sourceLabel(p.source)})`}>
        <PersonGlyph size={10} /> {policyChipText(p)}
      </span>
      {missingReviewStep(p, info.has_review_step) && (
        <span className="tag tag-warn" title="This pipeline (or a project copy of a built-in) has no human_review node, so nothing asks for the review">
          {NO_STEP_TEXT}
        </span>
      )}
      {waiting?.review && (
        <button className="tag tag-review-wait" title={parked ? "The run only waits for this review (it survives a restart). Open the review step." : "Open the review step"} onClick={() => onOpenReview(waiting)}>
          ⏳ {waitingText(waiting.review)}
        </button>
      )}
      {canControl && (
        <RowMenu
          label="Human review policy of this run"
          items={RUN_POLICY_CHOICES.map((c) => ({
            key: c.value ?? "inherit",
            text: `${(c.value ?? null) === own ? "✓ " : " "}${c.text}`,
            onSelect: () => onSet(c.value),
          }))}
        />
      )}
    </span>
  );
}

/** The review a `human_review` execution opened: what it is about, its files and comments, and the decisions it allows. */
export function ReviewBox({ project, reviewId, exec, canDecide }: { project: string; reviewId: string; exec: Execution; canDecide: boolean }) {
  const [review, setReview] = useState<ReviewDetail | null>(null);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  // Reload when the step changes (a decision made elsewhere ends its wait).
  const sig = `${exec.status}|${exec.awaiting_human ? 1 : 0}`;
  useEffect(() => {
    let alive = true;
    api
      .review(project, reviewId)
      .then((r) => alive && (setReview(r), setLoadErr(null)))
      .catch((e) => alive && setLoadErr((e as Error).message));
    return () => {
      alive = false;
    };
  }, [project, reviewId, sig]);

  const decide = async (decision: ReviewDecision) => {
    setBusy(true);
    setErr(null);
    setNote(null);
    try {
      const reply = await api.decideReview(project, reviewId, decision, message.trim() || undefined);
      setNote(decisionReplyText(reply));
      setMessage("");
      // The detail (files, rounds, options) comes from the GET; the reply has the new status.
      setReview((r) => (r ? { ...r, ...reply.review } : r));
      api
        .review(project, reviewId)
        .then(setReview)
        .catch(() => {});
    } catch (e) {
      setErr(decisionErrorText(e as { message?: string; code?: string }));
    } finally {
      setBusy(false);
    }
  };

  if (!review) {
    return <div className="callout review-box">{loadErr ? <span className="err-line">Review {reviewId}: {loadErr}</span> : <span className="muted">Loading review {reviewId}…</span>}</div>;
  }
  const buttons = canDecide ? reviewDecisions(review) : [];
  const offersChanges = buttons.some((b) => b.decision === "request_changes");
  const s = review.subject;
  return (
    <div className="callout review-box">
      <div className="review-head">
        <PersonGlyph size={14} />
        <span className="strong">Review {review.id}</span>
        <span className={`pill review-st-${review.status}`}>{REVIEW_STATUS_LABEL[review.status] ?? review.status}</span>
        {review.round > 1 && <span className="muted small">round {review.round}</span>}
      </div>
      {review.title && <div className="review-title strong">{review.title}</div>}
      {review.summary.trim() && <Markdown className="review-summary" text={review.summary} />}
      <KV
        rows={[
          ["policy", `${POLICY_LABEL[review.policy.policy] ?? review.policy.policy} · ${sourceLabel(review.policy.source)}`],
          ["subject", s.kind === "change" ? [s.worktree ? `worktree ${s.worktree}` : "main workspace", s.branch ? `branch ${s.branch}` : null, `base ${s.base_commit.slice(0, 10)}`].filter(Boolean).join(" · ") : `document${s.path ? ` ${s.path}` : ""}`],
          ["merges", review.merges ? "approving lets the backlog item merge" : undefined],
          ["requested", fmtRelative(review.created_at)],
          ["decided", review.decided_at ? `${fmtRelative(review.decided_at)}${review.decided_by ? ` by ${review.decided_by}` : ""}${review.decided_via ? ` (${review.decided_via})` : ""}` : undefined],
          ["message", review.message || undefined],
        ]}
      />
      {note && <div className="callout ok small">{note}</div>}

      {s.kind === "change" && (
        <Section title={`Changed files (${review.files.length})`} defaultOpen>
          {review.files_error && <div className="err-line small">{review.files_error}</div>}
          {review.files.length === 0 && !review.files_error && <div className="muted small">No changes against the base.</div>}
          <ul className="review-files">
            {review.files.map((f) => (
              <li key={f.path} className="review-file">
                <span className={`review-fst fst-${f.status}`} title={fileStatusLabel(f.status)}>
                  {f.status}
                </span>
                <span className="mono wrap">
                  {f.old_path && f.old_path !== f.path ? `${f.old_path} → ` : ""}
                  {f.path}
                </span>
                {f.binary ? <span className="muted small">binary</span> : f.symlink ? <span className="muted small">symlink</span> : (
                  <span className="small review-delta">
                    <span className="ok">+{f.additions}</span> <span className="review-del">−{f.deletions}</span>
                  </span>
                )}
              </li>
            ))}
          </ul>
        </Section>
      )}

      {review.comments.length > 0 && (
        <Section title={`Comments (${review.comments.length})`} defaultOpen>
          <ul className="review-comments">
            {review.comments.map((c) => (
              <li key={c.id} className="review-comment">
                <div className="muted small">
                  <span className="mono">{c.path ? `${c.path}:${c.line}${c.side === "base" ? " (base)" : ""}` : "on the review"}</span> · round {c.round} · {c.author}
                </div>
                <div className="wrap">{c.body}</div>
              </li>
            ))}
          </ul>
        </Section>
      )}

      {review.rounds && review.rounds.filter((r) => r.id !== review.id).length > 0 && (
        <Section title="Earlier rounds" defaultOpen={false}>
          <ul className="review-comments">
            {review.rounds
              .filter((r) => r.id !== review.id)
              .map((r) => (
                <li key={r.id} className="review-comment">
                  <div className="small">
                    <span className="strong">{r.id}</span> round {r.round}: {REVIEW_STATUS_LABEL[r.status] ?? r.status}
                    {r.decided_by && <span className="muted"> by {r.decided_by}</span>}
                    {r.comments.length > 0 && <span className="muted"> · {r.comments.length} comments</span>}
                  </div>
                  {r.message && <div className="wrap small">{r.message}</div>}
                </li>
              ))}
          </ul>
        </Section>
      )}

      {err && <div className="callout error small">{err}</div>}
      {buttons.length > 0 && (
        <div className="review-decide">
          {offersChanges && (
            <textarea
              aria-label="Message to the agents"
              rows={3}
              value={message}
              placeholder="What should change? (optional; also sent with an approval)"
              onChange={(e) => setMessage(e.target.value)}
            />
          )}
          <div className="review-actions">
            {buttons.map((b) => (
              <button
                key={b.decision}
                className={`btn small${b.decision === "approve" ? " primary" : b.decision === "give_up" ? " danger" : ""}`}
                disabled={busy}
                onClick={() => {
                  if (b.decision === "give_up" && !confirm("Give up? The loop stops without this change.")) return;
                  void decide(b.decision);
                }}
              >
                {b.label}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
