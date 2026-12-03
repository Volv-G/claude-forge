import type { TurnStatus } from "../api/types";

// (Plain helpers, no runtime imports: unit-tested with node's type stripping.)

export interface TurnChip {
  /** Short text of the chip. */
  label: string;
  /** CSS modifier: ok | wait | warn | err | run | off. */
  tone: "ok" | "wait" | "warn" | "err" | "run" | "off";
  /** Longer explanation (tooltip). */
  title: string;
  /** Question to open, for "waiting for you". */
  questionId?: string;
}

/** What the status chip of an agent's latest turn shows; null = nothing to show. */
export function turnChip(t: TurnStatus | null | undefined): TurnChip | null {
  if (!t) return null;
  const why = t.summary || t.reason || "";
  switch (t.status) {
    case "done":
      return { label: "done", tone: "ok", title: why || "Finished its last turn" };
    case "waiting_for_run":
      return { label: "waiting for run", tone: "wait", title: `Waiting for ${t.run_ids?.length ? t.run_ids.join(", ") : "a run"}${why ? `: ${why}` : ""}` };
    case "waiting_for_human":
      return { label: "waiting for you", tone: "warn", title: why || "Waiting for your answer", questionId: t.question_id };
    case "blocked":
      return { label: "blocked", tone: "err", title: t.reason ? `Blocked: ${t.reason}` : why || "Blocked" };
    case "unfinished":
      return { label: "unfinished", tone: "err", title: `Ended its turn without end_turn after ${t.retries} reminder(s): ${why}` };
    case "interrupted":
      return { label: "interrupted", tone: "err", title: "The turn was interrupted by a server restart or crash" };
    case "running":
      return { label: "running", tone: "run", title: "Turn in progress" };
    default:
      // A status this UI doesn't know yet: show it as plain text.
      return { label: String(t.status).replace(/_/g, " "), tone: "off", title: why };
  }
}

/** Where a chip that waits for the user links: the project page, which lists its open questions. */
export function turnChipHref(projectId: string, chip: TurnChip | null): string | undefined {
  return chip?.questionId ? `#/projects/${encodeURIComponent(projectId)}` : undefined;
}
