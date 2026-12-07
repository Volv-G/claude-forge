import { chatImagePath } from "../api/client";
import type { LogEntry } from "../api/types";
import { fmtTime } from "../util/format";
import { Markdown } from "./Markdown";
import { SentFileChips } from "./AttachmentChips";
import "./question.css";

type QuestionLog = Extract<LogEntry, { kind: "question" }>;

/** Transcript record of a question and how it ended (answered, dismissed, cancelled), with the answer's images and files (`chatId`: whose chat images and attachments they are). */
export function QuestionEntry({ entry, chatId }: { entry: QuestionLog; chatId: string }) {
  const label = entry.status === "answered" ? "answered" : entry.status === "dismissed" ? "dismissed" : "cancelled";
  const images = entry.images ?? [];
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
      {images.length > 0 && (
        <div className="q-entry-images">
          {images.map((i) => (
            <a key={i.label} href={chatImagePath(chatId, i.file)} target="_blank" rel="noreferrer" title={i.label}>
              <img src={chatImagePath(chatId, i.file)} alt={i.label} loading="lazy" />
            </a>
          ))}
        </div>
      )}
      <SentFileChips chatId={chatId} files={entry.files ?? []} />
      {entry.status === "cancelled" && <div className="muted small">The asker gave up before an answer.</div>}
    </div>
  );
}
