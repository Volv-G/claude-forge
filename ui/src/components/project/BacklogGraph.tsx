import { useMemo } from "react";
import type { BacklogItem, RunSummary } from "../../api/types";
import { FlowGraph } from "../../graph/FlowGraph";
import { backlogLayout, backlogNodeStates } from "../../util/backlogGraph";

/**
 * The backlog as a graph (the run view's graph component): items are nodes coloured by status, dependencies are edges.
 * Click a node to select the item (and show its drawer), double-click it to open its latest run; operators drag from one
 * node's output to another's input to make it depend on the first.
 */
export function BacklogGraph({
  items,
  runs,
  selectedId,
  onSelect,
  onOpen,
  onConnect,
}: {
  items: BacklogItem[];
  /** The live summaries of the inner runs, by id: a running node shows the node its run is at. */
  runs?: Record<string, RunSummary>;
  selectedId: string | null;
  onSelect: (id: string | null) => void;
  onOpen?: (id: string) => void;
  onConnect?: (dep: string, item: string) => void;
}) {
  const structure = items.map((i) => `${i.id}:${i.deps.map((d) => d.item).join("+")}:${i.lane ?? ""}:${i.title}`).join("|");
  // The layout follows the structure only; statuses change the colours, not the places.
  const layout = useMemo(() => backlogLayout(items), [structure]); // eslint-disable-line react-hooks/exhaustive-deps
  const states = useMemo(() => backlogNodeStates(items, runs), [items, runs]);
  if (items.length === 0) return <div className="muted">Nothing to draw yet.</div>;
  return (
    <>
      <div className="muted tiny">Click an item to see it; double-click it to open its latest run.</div>
      <div className="bl-graph">
        <FlowGraph layout={layout} nodeState={states} selectedId={selectedId} onSelect={onSelect} onOpen={onOpen} onConnect={onConnect} />
      </div>
    </>
  );
}
