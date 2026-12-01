import type { LogEntry } from "../api/types";
import { fmtTime } from "../util/format";
import { Markdown } from "./Markdown";
import "./question.css";

type QuestionLog = Extract<LogEntry, { kind: "question" }>;

/** Transcript record of a question and how it ended (answered, dismissed, cancelled). */
export function QuestionEntry({ entry }: { entry: QuestionLog }) {
  const label = entry.status === "answered" ? "answered" : entry.status === "dismissed" ? "dismissed" : "cancelled";
  return (
    <div className={`q-entry st-${entry.status}`}>
      <div className="q-entry-head muted tiny">
        <span className="q-pill-icon">?</span> {entry.id} · {entry.asker} asked · {label}
        {entry.by ? ` by ${entry.by}` : ""} · {fmtTime(entry.ts)}
      </div>
      <div className="q-entry-q">
        <Markdown text={entry.question} />
      </div>
      {entry.options && entry.options.length > 0 && <div className="muted small">Options: {entry.options.join(" · ")}</div>}
      {entry.answer && (
        <div className="q-entry-a">
          <span className="muted small">{entry.status === "dismissed" ? "Dismissed: " : "Answer: "}</span>
          {entry.answer}
        </div>
      )}
      {entry.status === "cancelled" && <div className="muted small">The asker gave up before an answer.</div>}
    </div>
  );
}
