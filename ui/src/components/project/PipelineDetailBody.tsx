import { useState } from "react";
import { Diagnostics } from "../common";
import { PipelineGraphView } from "../../graph/PipelineGraphView";
import type { PipelineDetail } from "../../api/types";

/**
 * A pipeline's definition: description, diagnostics, and the graph or the YAML (tabs). Shared by
 * the pipeline page and the project's graph dialog. `onOpenPipeline`: opening a sub-pipeline node.
 */
export function PipelineDetailBody({ detail, graphHeight, onOpenPipeline }: { detail: PipelineDetail; graphHeight?: number | string; onOpenPipeline?: (name: string) => void }) {
  const [tab, setTab] = useState<"graph" | "yaml">("graph");
  return (
    <>
      {detail.spec?.description && <p className="muted">{detail.spec.description}</p>}
      <Diagnostics items={detail.diagnostics} />
      <div className="tabs">
        <button className={`tab ${tab === "graph" ? "active" : ""}`} onClick={() => setTab("graph")}>
          Graph
        </button>
        <button className={`tab ${tab === "yaml" ? "active" : ""}`} onClick={() => setTab("yaml")}>
          YAML
        </button>
      </div>
      {tab === "graph" && detail.graph ? (
        <PipelineGraphView graph={detail.graph} height={graphHeight} onOpenPipeline={onOpenPipeline} />
      ) : tab === "graph" ? (
        <div className="callout muted">No graph yet: fix the problems above (the graph needs every node to resolve). The YAML tab shows the source.</div>
      ) : (
        <pre className="mono yaml-view" style={graphHeight ? { maxHeight: graphHeight } : undefined}>
          {detail.yaml}
        </pre>
      )}
    </>
  );
}
