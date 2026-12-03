import { Icon } from "../Icon";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAuth } from "../../state/auth";
import { navigate } from "../../util/nav";
import { Diagnostics } from "../common";
import { PipelineGraphView } from "../../graph/PipelineGraphView";
import { Modal } from "../ui/Modal";
import type { PipelineDetail, PipelineListItem } from "../../api/types";

function PipelineModal({ projectId, name, onClose }: { projectId: string; name: string; onClose: () => void }) {
  const { can } = useAuth();
  const [detail, setDetail] = useState<PipelineDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [tab, setTab] = useState<"graph" | "yaml">("graph");
  useEffect(() => {
    api
      .projectPipeline(projectId, name)
      .then(setDetail)
      .catch((e) => setErr((e as Error).message));
  }, [projectId, name]);
  return (
    <Modal title={`Graph · ${name}`} onClose={onClose} className="modal-graph">
      {err && <div className="callout error">{err}</div>}
      {!detail && !err && <div className="muted">Loading…</div>}
      {detail && (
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
            <PipelineGraphView graph={detail.graph} />
          ) : tab === "graph" ? (
            <div className="callout muted">No graph yet: fix the problems above (the graph needs every node to resolve). The YAML tab shows the source.</div>
          ) : (
            <pre className="mono yaml-view">{detail.yaml}</pre>
          )}
          <div className="modal-actions">
            <span className="mono tiny muted">{detail.file}</span>
            <div className="spacer" />
            {can("operator") && (
              <button
                className="btn primary"
                onClick={() => navigate(`#/runs/new?pipeline=${encodeURIComponent(name)}&project=${encodeURIComponent(projectId)}`)}
              >
                ▶ Run…
              </button>
            )}
          </div>
        </>
      )}
    </Modal>
  );
}

/** The project's graphs (pipelines); a click opens the graph in a dialog. */
export function GraphsSection({ projectId, pipelines }: { projectId: string; pipelines: PipelineListItem[] }) {
  const [pipeline, setPipeline] = useState<string | null>(null);
  return (
    <>
        <div className="pdetail-section">
          <div className="pdetail-h">
            <Icon name="pipelines" size={16} /> Graphs <span className="muted">{pipelines.length}</span>
          </div>
          {pipelines.length === 0 && <div className="muted small">No graphs yet — ask Prime to build one.</div>}
          {pipelines.map((pl) => (
            <div key={pl.name} className="pgraph" onClick={() => setPipeline(pl.name)}>
              <div className="pgraph-top">
                <span className="mono strong">{pl.name}</span>
                {pl.diagnostics.length > 0 && <span className="warn small">⚠ {pl.diagnostics.length}</span>}
              </div>
              {pl.description && <div className="muted small">{pl.description}</div>}
            </div>
          ))}
        </div>
      {pipeline && <PipelineModal projectId={projectId} name={pipeline} onClose={() => setPipeline(null)} />}
    </>
  );
}
