/**
 * Sub-runs in the UI (docs/design/subpipelines.md §7.3): the child runs that sub-pipeline nodes
 * start. The crumb chain of a sub-run, the run list's grouping under parents, costs that include
 * sub-runs, and how a sub-pipeline node shows in the run graph.
 */
import type { Execution, ExecStatus, Run, RunParent, RunStatus, RunSummary } from "../api/types";
import type { Crumb } from "./crumbs.ts";
import { runHref } from "./routes.ts";
import { nodeOfExec } from "./runNode.ts";

/** How many ancestors the crumb walks (sub-pipelines nest at most 4 deep). */
const MAX_DEPTH = 4;

/** The parent run with its sub-pipeline node focused: the back action of a sub-run. */
export function parentNodeHref(parent: RunParent): string {
  const node = nodeOfExec(parent.exec_id) ?? parent.exec_id;
  return `${runHref(parent.run_id)}?focus=${encodeURIComponent(node)}&exec=${encodeURIComponent(parent.exec_id)}`;
}

/** The node of its parent a sub-run runs for (`build` for a parent execution `build#2`). */
export function subRunNode(parent: RunParent): string {
  return nodeOfExec(parent.exec_id) ?? parent.exec_id;
}

/** How a run is named in a crumb: `feature (run)` for a top-level run, `build (sub-run, dev-loop)` for a sub-run. */
export function runCrumbLabel(r: Pick<RunSummary, "pipeline_name" | "label" | "parent">): string {
  return r.parent ? `${subRunNode(r.parent)} (sub-run, ${r.pipeline_name})` : `${r.label || r.pipeline_name} (run)`;
}

/**
 * The ancestors of a sub-run as crumbs, outermost first (up to 4 levels): each links back to that
 * run with the node it came from focused. Ancestors not among `byId` (not loaded yet) end the walk
 * with a crumb named from `parent.chain`.
 */
export function subRunCrumbs(parent: RunParent | undefined, byId: ReadonlyMap<string, RunSummary>): Crumb[] {
  const out: Crumb[] = [];
  let link = parent;
  while (link && out.length < MAX_DEPTH) {
    const href = parentNodeHref(link);
    const a = byId.get(link.run_id);
    if (!a) {
      const pipeline = link.chain[link.chain.length - 1] ?? link.run_id;
      out.unshift({ label: link.depth > 1 ? `${pipeline} (sub-run)` : `${pipeline} (run)`, href, title: link.run_id });
      break;
    }
    out.unshift({ label: runCrumbLabel(a), href, title: a.id });
    link = a.parent;
  }
  return out;
}

/** One sub-run under its top-level run in the run list. */
export interface SubRunRow {
  run: RunSummary;
  /** 1 for a direct sub-run, 2 for its sub-runs, ... */
  depth: number;
}

/** A top-level row of the run list with its sub-runs. */
export interface RunGroup {
  run: RunSummary;
  /** All sub-runs below it (depth first, oldest first per level). */
  subRuns: SubRunRow[];
  /** Direct sub-runs (the "N sub-runs" chip). */
  direct: number;
  /** The run's own cost plus all its sub-runs'. */
  cost: number;
}

/** Sub-runs by parent run id, oldest first. */
function childIndex(runs: RunSummary[]): Map<string, RunSummary[]> {
  const kids = new Map<string, RunSummary[]>();
  for (const r of runs) {
    if (!r.parent) continue;
    (kids.get(r.parent.run_id) ?? kids.set(r.parent.run_id, []).get(r.parent.run_id)!).push(r);
  }
  for (const l of kids.values()) l.sort((a, b) => a.created_at.localeCompare(b.created_at));
  return kids;
}

/**
 * The run list grouped: top-level runs in the given order, each with its sub-runs (indented, any
 * depth) and its cost including them. A sub-run whose parent isn't listed stays a row of its own,
 * so nothing disappears.
 */
export function groupRuns(runs: RunSummary[]): RunGroup[] {
  const ids = new Set(runs.map((r) => r.id));
  const kids = childIndex(runs);
  const groups: RunGroup[] = [];
  for (const r of runs) {
    if (r.parent && ids.has(r.parent.run_id)) continue;
    const subRuns: SubRunRow[] = [];
    let cost = r.cost_usd;
    const seen = new Set([r.id]);
    const walk = (id: string, depth: number) => {
      for (const c of kids.get(id) ?? []) {
        if (seen.has(c.id)) continue;
        seen.add(c.id);
        subRuns.push({ run: c, depth });
        cost += c.cost_usd;
        walk(c.id, depth + 1);
      }
    };
    walk(r.id, 1);
    groups.push({ run: r, subRuns, direct: kids.get(r.id)?.length ?? 0, cost });
  }
  return groups;
}

/** "2 sub-runs" */
export function subRunsLabel(n: number): string {
  return `${n} sub-run${n === 1 ? "" : "s"}`;
}

/** The cost of a run's sub-runs (all attempts, any depth), from the run summaries. */
export function subRunsCost(runId: string, runs: RunSummary[]): number {
  const kids = childIndex(runs);
  let cost = 0;
  const seen = new Set([runId]);
  const walk = (id: string) => {
    for (const c of kids.get(id) ?? []) {
      if (seen.has(c.id)) continue;
      seen.add(c.id);
      cost += c.cost_usd;
      walk(c.id);
    }
  };
  walk(runId);
  return cost;
}

/**
 * A run's displayed total: its own agents' cost plus its sub-runs'. With the summaries loaded
 * they count every depth and attempt; before that, the live `subrun.cost_usd` of the current
 * sub-runs stands in.
 */
export function runCostInclSubRuns(run: Run, summaries: RunSummary[] | null): { own: number; sub: number } {
  let own = 0;
  let live = 0;
  for (const e of Object.values(run.executions)) {
    own += e.agent?.cost_usd ?? 0;
    live += e.subrun?.cost_usd ?? 0;
  }
  const fromList = summaries ? subRunsCost(run.id, summaries) : 0;
  return { own, sub: Math.max(live, fromList) };
}

/** The sub-run a sub-pipeline execution has (or had) running. */
export function subRunOf(e: Execution | undefined): string | undefined {
  return e?.subrun?.run_id;
}

/**
 * How a sub-pipeline node's latest activation shows in the run graph: coloured by the sub-run's
 * status, the sub-run's running nodes as its subtitle ("review#2 · tests#2").
 */
export function subPipelineNodeState(e: Execution): { status: ExecStatus; note?: string } {
  const sub = e.subrun;
  if (!sub) return { status: e.status };
  // A superseded or skipped activation keeps its own status; otherwise the sub-run's.
  const status: ExecStatus = e.status === "superseded" || e.status === "skipped" ? e.status : (sub.status as RunStatus);
  const active = sub.status === "running" && sub.active?.length ? sub.active.join(" · ") : undefined;
  return { status, note: active };
}

/** The inspector's line: "Sub-run: <id> · dev-loop · running review#2, tests#2". */
export function subRunText(sub: NonNullable<Execution["subrun"]>): string {
  const state = sub.status === "running" && sub.active?.length ? `running ${sub.active.join(", ")}` : sub.status;
  return `Sub-run: ${sub.run_id} · ${sub.pipeline} · ${state}`;
}
