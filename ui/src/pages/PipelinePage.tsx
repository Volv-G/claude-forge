import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { PipelineDetail } from "../api/types";
import { Icon } from "../components/Icon";
import { PipelineDetailBody } from "../components/project/PipelineDetailBody";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { useAuth } from "../state/auth";
import { useProjectName } from "../state/projectNames";
import { pipelineCrumbs } from "../util/crumbs";
import { navigate } from "../util/nav";
import { subPipelineHref } from "../util/routes";

/**
 * `#/projects/<id>/pipelines/<name>` (and `#/pipelines/<name>` for the global library): a
 * pipeline's definition, graph and YAML. Double-clicking a sub-pipeline node opens the inner
 * pipeline's page with this one added to the `via` trail; the crumb links back along it.
 */
export function PipelinePage({ projectId, name, via }: { projectId: string | null; name: string; via: string[] }) {
  const { can } = useAuth();
  const project = useProjectName(projectId);
  const [detail, setDetail] = useState<PipelineDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setDetail(null);
    setErr(null);
    (projectId ? api.projectPipeline(projectId, name) : api.pipeline(name))
      .then((d) => alive && setDetail(d))
      .catch((e) => alive && setErr((e as Error).message));
    return () => {
      alive = false;
    };
  }, [projectId, name]);
  const runHref = `#/runs/new?pipeline=${encodeURIComponent(name)}${projectId ? `&project=${encodeURIComponent(projectId)}` : ""}`;
  return (
    <>
      <SurfaceHeader
        crumbs={pipelineCrumbs(projectId, project?.name, project?.deleted, via)}
        icon={<Icon name="pipelines" size={20} />}
        title={name}
        subtitle={detail ? <span className="mono">{detail.file}</span> : undefined}
        actions={
          can("operator") && (
            <button className="btn primary" onClick={() => navigate(runHref)}>
              ▶ Run…
            </button>
          )
        }
      />
      <div className="page pipeline-page">
        {err && <div className="callout error">{err}</div>}
        {!detail && !err && <div className="muted">Loading…</div>}
        {detail && (
          <PipelineDetailBody
            detail={detail}
            graphHeight="max(420px, calc(100vh - 280px))"
            onOpenPipeline={(inner) => navigate(subPipelineHref(projectId, via, name, inner))}
          />
        )}
      </div>
    </>
  );
}
