import type { BacklogItem, ExecStatus, ItemStatus, RunSummary } from "../api/types";
import type { NodeState } from "../graph/FlowGraph";
import { assignLanes, buildNode, findBackEdges, place, type Layout, type PWire } from "../graph/layout.ts";
import { STATUS_LABEL, activeText, attemptText, currentRun } from "./backlog.ts";

/** The run-graph colour (`st-*` of a node) an item's status is drawn with. */
export function graphStatus(s: ItemStatus): ExecStatus {
  switch (s) {
    case "running":
    case "merging":
      return "running";
    case "succeeded":
      return "succeeded";
    case "failed":
    case "merge_conflict":
      return "failed";
    case "skipped":
      return "skipped";
    case "cancelled":
      return "cancelled";
    default:
      return "pending";
  }
}

/** The edge id of "`item` depends on `dep`". */
export const depWireId = (dep: string, item: string): string => `${dep}>${item}`;

/** What identifies the structure: which items, which dependencies (not the statuses). */
export function graphKey(items: BacklogItem[]): string {
  return [...items]
    .sort((a, b) => a.id.localeCompare(b.id))
    .map((i) => `${i.id}:${i.lane ?? ""}:${i.deps.map((d) => d.item).sort().join("+")}`)
    .join("|");
}

/**
 * The backlog as a graph for `FlowGraph`: items are nodes (one in, one out port), a dependency is an edge from the
 * dependency to the item. Items that wait on something that doesn't exist are drawn without that edge.
 */
export function backlogLayout(items: BacklogItem[]): Layout {
  const ids = new Set(items.map((i) => i.id));
  const nodes = items.map((i) => buildNode(i.id, "legacy", i.title, [{ name: "in", special: false, required: true }], [{ name: "out", special: false, required: true }], subText(i)));
  const wires: PWire[] = [];
  for (const i of items) {
    for (const d of i.deps) {
      if (!ids.has(d.item) || d.item === i.id) continue;
      wires.push({
        id: depWireId(d.item, i.id),
        from: d.item,
        fromPort: "out",
        to: i.id,
        toPort: "in",
        label: d.on_fail === "wait" ? "" : `${d.on_fail} if it fails`,
        back: false,
        lane: 0,
        required: true,
        output: "out",
      });
    }
  }
  const back = findBackEdges(nodes.map((n) => n.id), wires);
  for (const w of wires) w.back = back.has(w.id);
  const { positions, bottom, routes } = place(nodes, wires);
  assignLanes(wires, positions);
  for (const w of wires) {
    const pts = w.back ? undefined : routes.get(`${w.from}>${w.to}`);
    if (pts) w.via = pts.slice(1, -1).map((p) => [p.x, p.y] as [number, number]);
  }
  return { nodes, wires, positions, bottom, key: `backlog:${graphKey(items)}` };
}

/** The line under a node's title: `#id` and the lane. */
function subText(i: BacklogItem): string {
  return [`#${i.id}`, i.lane ? `lane ${i.lane}` : null].filter(Boolean).join(" · ");
}

/** The state of every node: colour by status, a note for what isn't obvious from it (and, while it runs, the node its run is at). */
export function backlogNodeStates(items: BacklogItem[], runs: Record<string, RunSummary> = {}): Map<string, NodeState> {
  const out = new Map<string, NodeState>();
  for (const i of items) {
    const last = i.attempts[i.attempts.length - 1];
    const run = currentRun(i);
    const at = i.status === "running" && run ? activeText(runs[run]) : "";
    const note = [i.status === "waiting_for_human" || i.status === "merge_conflict" || i.status === "blocked" ? STATUS_LABEL[i.status] : null, at ? `at ${at}` : null, attemptText(i) || null].filter(Boolean).join(" · ");
    out.set(i.id, { count: i.attempts.length, status: graphStatus(i.status), started_at: last?.started_at, ended_at: i.status === "running" ? undefined : last?.ended_at, note: note || undefined });
  }
  return out;
}
