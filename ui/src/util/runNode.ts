import type { GraphView, JsonValue } from "../api/types";

/** `code#3` -> node `code` (executions of runs from before graph model v2 have no `#`: their id is the node). */
export function nodeOfExec(execId: string | null | undefined): string | null {
  if (!execId) return null;
  const m = /^(.*)#\d+$/.exec(execId);
  return m ? m[1] : execId;
}

/** One input of a node activation: its resolved value and where it came from. */
export interface InputRow {
  name: string;
  /** The wire it is bound to (`review.comments`, `pipeline.task`), `literal`, or undefined when unwired. */
  source?: string;
  required: boolean;
  /** `value` is meaningful (the activation recorded it). */
  hasValue: boolean;
  value?: JsonValue;
}

/**
 * The inputs of a node with their wire sources (from the run's resolved graph) and the values
 * the activation received. Inputs the activation has but the graph doesn't list (older runs,
 * no graph) still show, without a source.
 */
export function inputRows(graph: GraphView | undefined, nodeId: string, inputs: JsonValue | undefined): InputRow[] {
  const values = inputs && typeof inputs === "object" && !Array.isArray(inputs) ? (inputs as Record<string, JsonValue>) : {};
  const rows: InputRow[] = [];
  const seen = new Set<string>();
  const node = graph?.nodes.find((n) => n.id === nodeId);
  for (const p of node?.inputs ?? []) {
    // `enabled` is a control input: show it only when it is wired or was recorded.
    if (p.special && !p.from && !(p.name in values)) continue;
    seen.add(p.name);
    rows.push({
      name: p.name,
      source: p.from ?? (p.literal !== undefined ? "literal" : undefined),
      required: p.required !== false,
      hasValue: p.name in values,
      value: values[p.name],
    });
  }
  for (const [name, value] of Object.entries(values)) {
    if (!seen.has(name)) rows.push({ name, required: true, hasValue: true, value });
  }
  return rows;
}

/** Sum of the agent costs of a node's activations. */
export function nodeCost(execs: Array<{ agent?: { cost_usd: number } | null }>): number {
  return execs.reduce((sum, e) => sum + (e.agent?.cost_usd ?? 0), 0);
}
