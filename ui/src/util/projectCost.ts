import type { ChatStatus, RunSummary } from "../api/types";

export interface ProjectCost {
  /** Prime's own cost (all its turns). */
  prime: number;
  /** All runs of the project: every worker and agent node, alive or deleted. */
  runs: number;
  total: number;
}

/**
 * The project's total cost. The runs part follows the live run events when the chat
 * has them (so it moves while a run is going); otherwise the server's figure.
 */
export function projectCost(status: ChatStatus | null | undefined, runs: Record<string, RunSummary> | undefined): ProjectCost {
  const prime = status?.total_cost_usd ?? 0;
  const list = Object.values(runs ?? {});
  const runsCost = list.length > 0 ? list.reduce((sum, r) => sum + (r.cost_usd ?? 0), 0) : (status?.runs_cost_usd ?? 0);
  return { prime, runs: runsCost, total: prime + runsCost };
}

/** Tooltip of the total: what it is made of. */
export function projectCostTitle(c: ProjectCost, fmtCost: (usd: number) => string): string {
  return `Total cost of the project: Prime ${fmtCost(c.prime)} + runs ${fmtCost(c.runs)} (all workers and agents, including deleted ones)`;
}
