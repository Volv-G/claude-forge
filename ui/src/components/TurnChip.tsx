import type { TurnStatus } from "../api/types";
import { turnChip, turnChipHref } from "../util/turnStatus";

/** Status chip of an agent's latest turn (done / waiting for run / waiting for you / blocked / unfinished / interrupted). */
export function TurnChip({ turn, projectId }: { turn: TurnStatus | null | undefined; projectId?: string }) {
  const chip = turnChip(turn);
  if (!chip) return null;
  const href = projectId ? turnChipHref(projectId, chip) : undefined;
  const title = turn?.implicit ? `${chip.title} (inferred: the turn ended without end_turn)` : chip.title;
  const cls = `tag turn-chip turn-${chip.tone}`;
  return href ? (
    <a className={cls} href={href} title={title}>
      {chip.label}
    </a>
  ) : (
    <span className={cls} title={title}>
      {chip.label}
    </span>
  );
}
