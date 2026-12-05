import { useMemo } from "react";
import type { BacklogItem } from "../../api/types";
import { FlowGraph } from "../../graph/FlowGraph";
import { backlogLayout, backlogNodeStates } from "../../util/backlogGraph";

/**
 * The backlog as a graph (the run view's graph component): items are nodes coloured by status, dependencies are edges.
 * Click a node to open the item; operators drag from one node's output to another's input to make it depend on the first.
 */
export function BacklogGraph({ items, selectedId, onSelect, onConnect }: { items: BacklogItem[]; selectedId: string | null; onSelect: (id: string | null) => void; onConnect?: (dep: string, item: string) => void }) {
  const structure = items.map((i) => `${i.id}:${i.deps.map((d) => d.item).join("+")}:${i.lane ?? ""}:${i.title}`).join("|");
  // The layout follows the structure only; statuses change the colours, not the places.
  const layout = useMemo(() => backlogLayout(items), [structure]); // eslint-disable-line react-hooks/exhaustive-deps
  const states = useMemo(() => backlogNodeStates(items), [items]);
  if (items.length === 0) return <div className="muted">Nothing to draw yet.</div>;
  return (
    <div className="bl-graph">
      <FlowGraph layout={layout} nodeState={states} selectedId={selectedId} onSelect={onSelect} onConnect={onConnect} />
    </div>
  );
}
