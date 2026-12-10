import type { Question, QuestionAnswer } from "../api/types";

/** Does the question offer the details box? Only questions with options do, unless the asker opted out (`allow_details: false`). */
export function takesDetails(q: Pick<Question, "options" | "allow_details">): boolean {
  return q.options.length > 0 && q.allow_details !== false;
}

/**
 * The answer body to send. `details` goes along only where the question takes it and something was chosen
 * (an option, or the `Other…` text); `other` is the `Other…` free text (already empty when that is not open).
 * Images and files are those of the whole answer (the markers sit in the other text or the details).
 */
export function buildAnswer(
  q: Pick<Question, "options" | "allow_details">,
  p: { choices: string[]; other: string; details: string; images: NonNullable<QuestionAnswer["images"]>; files: NonNullable<QuestionAnswer["files"]> },
): QuestionAnswer {
  const details = p.details.trim();
  const withDetails = takesDetails(q) && details !== "" && (p.choices.length > 0 || p.other.trim() !== "");
  return {
    choices: p.choices,
    ...(p.other.trim() ? { text: p.other.trim() } : {}),
    ...(withDetails ? { details } : {}),
    ...(p.images.length > 0 ? { images: p.images } : {}),
    ...(p.files.length > 0 ? { files: p.files } : {}),
  };
}

/** The recorded answer of the chat history: `choice: …` and `details: …` lines (details given) or the plain text. */
export function splitAnswer(text: string): { choice: string; details: string } | null {
  const m = /^choice: ([^\n]*)\ndetails: ([\s\S]*)$/.exec(text);
  return m ? { choice: m[1], details: m[2] } : null;
}
