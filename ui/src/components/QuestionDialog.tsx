import { useEffect, useRef, useState } from "react";
import { useAuth } from "../state/auth";
import { useMinimizedQuestions } from "../state/minimizedQuestions";
import { api, type QuestionBase } from "../api/client";
import type { Question } from "../api/types";
import { navigate } from "../util/nav";
import { isSendEnter } from "../util/enterKey";
import { Markdown } from "./Markdown";
import { backlogHref } from "../util/routes";
import { workerLabel } from "../util/agents";
import { useDraft } from "../state/useDraft";
import { useAttachments } from "../state/useAttachments";
import { dragHasFiles } from "../util/imagePaste";
import { droppedFiles, pastedFiles } from "../util/attachments";
import { AttachButton, ImageThumbs } from "./ImageThumbs";
import { AttachmentChips } from "./AttachmentChips";
import { buildAnswer, takesDetails } from "../util/questionDetails";
import { SHOW_QUESTIONS_EVENT, takeShowQuestions } from "../util/questionCounts";
import "./question.css";

/** Who asked, for people: `Prime`, `worker coder (<node>)` / `worker coder@coder/x (<node>)` (a role's worker in the main workspace / a worktree), `agent <node>`, `backlog:<backlog>/<item>`. */
export function askerLabel(q: Pick<Question, "asker">): string {
  const a = q.asker;
  if (a.kind === "prime") return "Prime";
  if (a.kind === "backlog") return `backlog:${a.backlog ?? ""}`;
  const node = a.exec_id ?? "an agent";
  return a.worker ? `worker ${workerLabel(a.worker, a.instance)} (${node})` : `agent ${node}`;
}

/**
 * The dialog for questions agents ask the user. Shows the open ones one at a
 * time (with a counter), can be minimized to a pill and restored. `base` says
 * which endpoints answer them (the project's, or the run's).
 */
export function QuestionDialog({
  questions,
  base,
  canAnswer = true,
  showProject = false,
}: {
  questions: Question[];
  /** Fixed, or per question (the overseer page shows the questions of all projects). */
  base: QuestionBase | ((q: Question) => QuestionBase);
  canAnswer?: boolean;
  /** Tag the questions with their project (the overseer page). */
  showProject?: boolean;
}) {
  // Questions the overseer still decides on are not shown to the user yet.
  const open = questions.filter((q) => q.status === "open" && q.triage !== "overseer");
  // Minimized questions are remembered per user (see util/minimizedQuestions): the dialog
  // only pops up while some open question has not been minimized (new, or escalated since).
  const { me } = useAuth();
  const mins = useMinimizedQuestions(me?.user?.username ?? "", questions);
  const minimized = open.length > 0 && open.every((q) => mins.isMinimized(q));
  const [index, setIndex] = useState(0);
  const count = open.length;

  // A click on a project's question chip (project list, overseer cards) shows its questions again, even if minimized.
  const [showTick, setShowTick] = useState(0);
  useEffect(() => {
    const on = () => setShowTick((t) => t + 1);
    window.addEventListener(SHOW_QUESTIONS_EVENT, on);
    return () => window.removeEventListener(SHOW_QUESTIONS_EVENT, on);
  }, []);
  useEffect(() => {
    // Not the overseer page dialog (showProject): its chips navigate to the project, whose own dialog honours the request.
    const project = showProject ? null : takeShowQuestions((p) => open.some((q) => q.project === p));
    if (project !== null) mins.restore(open.filter((q) => q.project === project));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showTick, count]);

  // The index stays in range.
  useEffect(() => {
    if (index >= count) setIndex(Math.max(0, count - 1));
  }, [count, index]);

  if (count === 0) return null;
  const q = open[Math.min(index, count - 1)];

  if (minimized) {
    return (
      <button className="q-pill" onClick={() => mins.restore(open)} title="Show the question">
        <span className="q-pill-icon">?</span>
        {count === 1 ? "1 question waiting" : `${count} questions waiting`}
      </button>
    );
  }
  return (
    <div className="q-backdrop">
      <div className="q-dialog" role="dialog" aria-label="Question from an agent">
        <div className="q-head">
          <span className="q-title">
            <span className="q-pill-icon">?</span> {showProject && q.project && q.project !== "_overseer" && <span className="tag">{q.project}</span>} {askerLabel(q)} asks
          </span>
          {count > 1 && (
            <span className="q-counter">
              <button className="btn ghost small" disabled={index === 0} onClick={() => setIndex(index - 1)} aria-label="Previous question">
                ‹
              </button>
              <span className="muted small">
                {Math.min(index, count - 1) + 1} of {count}
              </span>
              <button className="btn ghost small" disabled={index >= count - 1} onClick={() => setIndex(index + 1)} aria-label="Next question">
                ›
              </button>
            </span>
          )}
          <div className="spacer" />
          <button className="btn ghost small" onClick={() => mins.minimize(open)} title="Minimize (the question stays open)">
            ▁ Minimize
          </button>
        </div>
        <QuestionForm key={q.project + q.id} q={q} base={typeof base === "function" ? base(q) : base} canAnswer={canAnswer} />
      </div>
    </div>
  );
}

function QuestionForm({ q, base, canAnswer }: { q: Question; base: QuestionBase; canAnswer: boolean }) {
  const [choices, setChoices] = useState<string[]>([]);
  const [other, setOther] = useState(false);
  // The free-text answer works like the chat composer: pasted, dropped or picked files are
  // uploaded to the question's project (or the overseer's): images as chat images, other files
  // as attachments; the text refers to them as [image-1] / [file-1]. Runs without a project
  // have nowhere to keep them.
  // The details box (options only) is a second text box; both share one set of attachments and labels.
  const otherDraft = useDraft(`${q.project ?? ""}/${q.id}`);
  const detailsDraft = useDraft(`${q.project ?? ""}/${q.id}/details`);
  const [inDetails, setInDetails] = useState(false);
  const { text } = otherDraft;
  const detailsText = detailsDraft.text;
  const detailsBox = takesDetails(q);
  const sharedLabels = useRef<string[]>([]);
  const [dismissing, setDismissing] = useState(false);
  const [why, setWhy] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const hasOptions = q.options.length > 0;
  const imageChat = q.project && (q.allow_free_text || detailsBox) ? q.project : "";
  const textOpen = q.allow_free_text && (!hasOptions || other);
  // Attachments go where the caret was last: the details box, or the Other… text.
  const draft = detailsBox && (inDetails || !textOpen) ? detailsDraft : otherDraft;
  const markers = {
    labelsRef: sharedLabels,
    insertMarker: (l: string) => draft.insertMarker(l),
    removeMarker: (l: string) => {
      sharedLabels.current = sharedLabels.current.filter((x) => x !== l);
      otherDraft.removeMarker(l);
      detailsDraft.removeMarker(l);
    },
  };
  const uploads = useAttachments(imageChat, markers, setErr);
  const [dragging, setDragging] = useState(false);

  const pick = (o: string) => {
    if (q.multiple) setChoices((c) => (c.includes(o) ? c.filter((x) => x !== o) : [...c, o]));
    else {
      setChoices([o]);
      setOther(false);
    }
  };
  const pickOther = () => {
    if (q.multiple) setOther((v) => !v);
    else {
      setChoices([]);
      setOther(true);
    }
  };
  const attachOpen = textOpen || detailsBox;
  const freeText = textOpen ? text.trim() : "";
  const canAttach = attachOpen && imageChat !== "" && canAnswer && !busy;
  const images = attachOpen ? uploads.ready.images : [];
  const files = attachOpen ? uploads.ready.files : [];
  const pendingImages = attachOpen && (uploads.uploading || uploads.hasError);
  // Details alone are no answer: they go with a choice.
  const ready = (choices.length > 0 || freeText !== "" || (textOpen && (images.length > 0 || files.length > 0))) && !pendingImages;

  const onPaste = (e: React.ClipboardEvent) => {
    if (!canAttach) return;
    const picked = pastedFiles(e.clipboardData);
    if (picked.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    uploads.add(picked);
  };
  const onDrop = (e: React.DragEvent) => {
    setDragging(false);
    if (!canAttach) return;
    const files = droppedFiles(e.dataTransfer);
    if (files.length === 0) return;
    e.preventDefault();
    draft.readSelection();
    uploads.add(files);
  };
  const onPick = (files: File[]) => {
    draft.prepareAttach();
    uploads.add(files);
  };

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setErr(null);
    try {
      await fn();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const submit = () => run(() => api.answerQuestion(base, q.id, buildAnswer(q, { choices, other: freeText, details: detailsText, images, files })));
  const dismiss = () => run(() => api.dismissQuestion(base, q.id, why.trim()));

  const canSubmit = canAnswer && !busy && ready;
  const canDismiss = canAnswer && !busy && why.trim() !== "";
  // Enter anywhere in the form acts like the primary button (when valid);
  // Shift+Enter falls through (new line in a textarea). Buttons keep their own Enter.
  const onKeyDown = (e: React.KeyboardEvent) => {
    if (!isSendEnter({ key: e.key, shiftKey: e.shiftKey, ctrlKey: e.ctrlKey, altKey: e.altKey, metaKey: e.metaKey, isComposing: e.nativeEvent.isComposing })) return;
    if (["BUTTON", "A"].includes((e.target as HTMLElement).tagName)) return;
    e.preventDefault();
    if (busy) return;
    if (dismissing) {
      if (canDismiss) dismiss();
    } else if (canSubmit) submit();
  };

  return (
    <div className="q-body" onKeyDown={onKeyDown}>
      <div className="q-text">
        <Markdown text={q.question} />
      </div>
      {q.context && (
        <div className="q-context">
          <div className="q-context-label muted tiny">Why it asks</div>
          <Markdown text={q.context} />
        </div>
      )}
      {q.escalation_note && (
        <div className="callout q-escalated">
          <span className="strong">Passed on by the overseer:</span> {q.escalation_note}
        </div>
      )}
      {q.asker_gone && (
        <div className="callout q-gone">
          {q.asker.worker
            ? `${askerLabel(q)} is no longer running; your answer is kept in the worker's memory and delivered the next time it works.`
            : `${askerLabel(q)} is no longer running; an answer cannot reach it.`}
        </div>
      )}
      {q.asker.run_id && (
        <div className="muted small">
          from run{" "}
          <button className="link" onClick={() => navigate(`#/runs/${encodeURIComponent(q.asker.run_id!)}`)}>
            {q.asker.run_id}
          </button>
        </div>
      )}
      {q.asker.kind === "backlog" && q.project && q.asker.backlog && (
        <div className="muted small">
          in the backlog{" "}
          <button className="link" onClick={() => navigate(backlogHref(q.project!, q.asker.backlog!.split("/")[0]))}>
            {q.asker.backlog.split("/")[0]}
          </button>
        </div>
      )}
      {!canAnswer && <div className="callout">You don't have the role needed to answer.</div>}

      <fieldset className="q-choices" disabled={!canAnswer || busy}>
        {hasOptions && <legend className="muted small">{q.multiple ? "Choose one or more" : "Choose one"}</legend>}
        {q.options.map((o) => (
          <label key={o} className="q-choice">
            <input type={q.multiple ? "checkbox" : "radio"} name={`q-${q.id}`} checked={choices.includes(o)} onChange={() => pick(o)} />
            <span>{o}</span>
          </label>
        ))}
        {hasOptions && q.allow_free_text && (
          <label className="q-choice">
            <input type={q.multiple ? "checkbox" : "radio"} name={`q-${q.id}`} checked={other} onChange={pickOther} />
            <span>Other…</span>
          </label>
        )}
        {textOpen && (
          <div
            className={`q-answer ${dragging ? "dragging" : ""}`}
            onDragOver={(e) => {
              if (canAttach && dragHasFiles(e.dataTransfer.types)) {
                e.preventDefault();
                setDragging(true);
              }
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={onDrop}
          >
            {!detailsBox && <ImageThumbs images={uploads.images} onRemove={uploads.remove} />}
            {!detailsBox && <AttachmentChips files={uploads.files} onRemove={uploads.remove} />}
            <div className="q-answer-row">
              <textarea
                ref={otherDraft.ref}
                className="q-other"
                rows={3}
                autoFocus={!hasOptions}
                placeholder={(hasOptions ? "Your own answer" : "Your answer") + (imageChat ? " (paste or drop files)" : "")}
                value={text}
                onChange={otherDraft.onChange}
                onSelect={otherDraft.readSelection}
                onFocus={() => setInDetails(false)}
                onPaste={onPaste}
              />
              {imageChat !== "" && !detailsBox && <AttachButton onFiles={onPick} disabled={!canAttach} />}
            </div>
          </div>
        )}
        {detailsBox && (
          <div
            className={`q-answer q-details ${dragging ? "dragging" : ""}`}
            data-testid="q-details"
            onDragOver={(e) => {
              if (canAttach && dragHasFiles(e.dataTransfer.types)) {
                e.preventDefault();
                setDragging(true);
              }
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => {
              setInDetails(true);
              onDrop(e);
            }}
          >
            <label className="muted small" htmlFor={`q-details-${q.id}`}>
              Details (optional) — added to the chosen option{q.multiple ? "s" : ""}
            </label>
            <ImageThumbs images={uploads.images} onRemove={uploads.remove} />
            <AttachmentChips files={uploads.files} onRemove={uploads.remove} />
            <div className="q-answer-row">
              <textarea
                id={`q-details-${q.id}`}
                ref={detailsDraft.ref}
                className="q-other"
                rows={3}
                placeholder={"Anything the asker should know about your choice" + (imageChat ? " (paste or drop files)" : "")}
                value={detailsText}
                onChange={detailsDraft.onChange}
                onSelect={detailsDraft.readSelection}
                onFocus={() => setInDetails(true)}
                onPaste={onPaste}
              />
              {imageChat !== "" && <AttachButton onFiles={onPick} disabled={!canAttach} />}
            </div>
          </div>
        )}
      </fieldset>

      {dismissing && (
        <div className="q-dismiss">
          <label className="muted small">Why are you not answering? (the agent gets this)</label>
          <textarea className="q-other" rows={2} autoFocus value={why} onChange={(e) => setWhy(e.target.value)} placeholder="e.g. not relevant, decide yourself" />
        </div>
      )}
      {err && <div className="callout error">{err}</div>}
      <div className="q-actions">
        {!dismissing ? (
          <>
            <button className="btn ghost" disabled={!canAnswer || busy} onClick={() => setDismissing(true)}>
              Dismiss…
            </button>
            <div className="spacer" />
            <span className="muted tiny q-hint">Enter to send · Shift+Enter for a new line</span>
            <button className="btn primary" disabled={!canAnswer || busy || !ready} onClick={submit}>
              Answer
            </button>
          </>
        ) : (
          <>
            <button className="btn ghost" disabled={busy} onClick={() => setDismissing(false)}>
              Back
            </button>
            <div className="spacer" />
            <span className="muted tiny q-hint">Enter to confirm · Shift+Enter for a new line</span>
            <button className="btn danger" disabled={!canAnswer || busy || why.trim() === ""} onClick={dismiss}>
              Dismiss question
            </button>
          </>
        )}
      </div>
    </div>
  );
}
