import type { LogEntry } from "../api/types";
import { fmtTime } from "../util/format";
import { Markdown } from "./Markdown";
import { UserText } from "./UserText";
import { splitAnswer } from "../util/questionDetails";
import { SentFileChips } from "./AttachmentChips";
import "./question.css";

type QuestionLog = Extract<LogEntry, { kind: "question" }>;

/** Transcript record of a question and how it ended (answered, dismissed, cancelled), with the answer's images and files (`chatId`: whose chat images and attachments they are). */
export function QuestionEntry({ entry, chatId }: { entry: QuestionLog; chatId: string }) {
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
          {(() => {
            // With details the recorded answer has `choice: …` and `details: …` lines.
            const parts = entry.status === "answered" ? splitAnswer(entry.answer) : null;
            if (!parts) return <UserText text={entry.answer} images={entry.images ?? []} chatId={chatId} />;
            return (
              <>
                <UserText text={parts.choice} images={entry.images ?? []} chatId={chatId} />
                <div className="muted small">Details:</div>
                <UserText text={parts.details} images={entry.images ?? []} chatId={chatId} />
              </>
            );
          })()}
        </div>
      )}
      <SentFileChips chatId={chatId} files={entry.files ?? []} />
      {entry.status === "cancelled" && <div className="muted small">The asker gave up before an answer.</div>}
    </div>
  );
}
