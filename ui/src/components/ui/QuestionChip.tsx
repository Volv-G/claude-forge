import { questionChipLabel, questionChipTitle, requestShowQuestions } from "../../util/questionCounts";

/** "2 questions" chip of a project with open questions for the user; a click opens them (`onOpen` first, e.g. to select the project). */
export function QuestionChip({ project, count, onOpen }: { project: string; count: number; onOpen?: () => void }) {
  if (count <= 0) return null;
  return (
    <button
      type="button"
      className="tag tag-warn q-chip"
      title={questionChipTitle(count)}
      aria-label={questionChipTitle(count)}
      onClick={(e) => {
        e.stopPropagation();
        onOpen?.();
        requestShowQuestions(project);
      }}
    >
      ? {questionChipLabel(count)}
    </button>
  );
}
