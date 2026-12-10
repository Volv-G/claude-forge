import type { ChatFile, ChatImage } from "./chat";

export type QuestionStatus = "open" | "answered" | "dismissed" | "cancelled";

/** A question an agent (Prime or a pipeline agent / worker) asked the user. */
export interface Question {
  /** `Q<n>`, unique within the project (or the run, for runs without a project). */
  id: string;
  project?: string;
  run_id?: string;
  asker: { kind: "prime" | "agent" | "backlog"; run_id?: string; exec_id?: string; worker?: string; instance?: string; backlog?: string };
  question: string;
  options: string[];
  multiple: boolean;
  allow_free_text: boolean;
  /** With options: the user may add details (text, images, files) to the chosen option(s). Absent on older questions (= true). */
  allow_details?: boolean;
  context?: string;
  wait: boolean;
  status: QuestionStatus;
  created_at: string;
  resolved_at?: string;
  resolved_by?: string;
  /** `images`: pasted/dropped into the answer, served as chat images of the project (or the overseer). */
  answer?: { choices: string[]; text?: string; details?: string; images?: ChatImage[]; files?: ChatFile[] };
  explanation?: string;
  /** Open question whose asking node is gone (e.g. after a restart). */
  asker_gone?: boolean;
  /** Goes straight to the user (never triaged by the overseer). */
  direct?: boolean;
  /** \`overseer\`: the overseer decides first (hidden from the user); \`escalated\`: passed on to the user. */
  triage?: "overseer" | "escalated";
  /** The overseer's note when it escalated. */
  escalation_note?: string;
}

export interface QuestionAnswer {
  choices?: string[];
  text?: string;
  /** Details alongside the chosen option(s), for questions that take them (`takesDetails`). */
  details?: string;
  /** Uploaded with `api.uploadChatImage` to the chat of the question's project (or the overseer); the text refers to them as `[image-1]`, .... */
  images?: { label: string; file: string }[];
  /** Uploaded with `api.uploadAttachment` to the attachments of the question's project (or the overseer); the text refers to them as `[file-1]`, .... */
  files?: { label: string; id: string }[];
}
