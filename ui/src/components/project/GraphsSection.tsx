import { Icon } from "../Icon";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAuth } from "../../state/auth";
import { navigate } from "../../util/nav";
import { libraryHref, pipelineHref, subPipelineHref } from "../../util/routes";
import { comparisonText } from "../../util/library";
import { PipelineDetailBody } from "./PipelineDetailBody";
import { Modal } from "../ui/Modal";
import type { PipelineDetail, PipelineListItem } from "../../api/types";

function PipelineModal({ projectId, name, onClose }: { projectId: string; name: string; onClose: () => void }) {
  const { can } = useAuth();
  const [detail, setDetail] = useState<PipelineDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);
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
          <PipelineDetailBody detail={detail} onOpenPipeline={(inner) => navigate(subPipelineHref(projectId, [], name, inner))} />
          <div className="modal-actions">
            <span className="mono tiny muted">{detail.file}</span>
            <div className="spacer" />
            <a className="btn" href={pipelineHref(projectId, name)} title="Open this pipeline on its own page">
              Open ↗
            </a>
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
            <div className="spacer" />
            <a className="small" href={libraryHref(projectId)} title="Every pipeline this project can use: its own, shared, library and built-in">
              Library →
            </a>
          </div>
          {pipelines.length === 0 && <div className="muted small">No graphs yet — ask Prime to build one.</div>}
          {pipelines.map((pl) => (
            <div key={pl.name} className="pgraph" onClick={() => setPipeline(pl.name)}>
              <div className="pgraph-top">
                <span className="mono strong">{pl.name}</span>
                {pl.diagnostics.length > 0 && <span className="warn small">⚠ {pl.diagnostics.length}</span>}
                {comparisonText(pl.compared_to_builtin) && (
                  <span className="pgraph-badge" title={pl.compared_to_builtin?.status === "defaults_only" ? (pl.compared_to_builtin.hint ?? `defaults of: ${pl.compared_to_builtin.inputs.join(", ")}`) : "compared with the built-in pipeline of this name"}>
                    {comparisonText(pl.compared_to_builtin)}
                  </span>
                )}
              </div>
              {pl.description && <div className="muted small">{pl.description}</div>}
            </div>
          ))}
        </div>
      {pipeline && <PipelineModal projectId={projectId} name={pipeline} onClose={() => setPipeline(null)} />}
    </>
  );
}
