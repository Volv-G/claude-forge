import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { PageSummary } from "../api/types";
import { fmtRelative, navigate } from "../util/format";
import "./pages.css";

export function pagePath(projectId: string, pageId: string) {
  return `#/projects/${encodeURIComponent(projectId)}/pages/${encodeURIComponent(pageId)}`;
}

/** Project panel section: the project's interactive pages (docs/pages.md). */
export function PagesSection({ projectId }: { projectId: string }) {
  const [pages, setPages] = useState<PageSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const load = () =>
      api
        .pages(projectId)
        .then((r) => alive && (setPages(r.pages), setError(null)))
        .catch((e) => alive && setError((e as Error).message));
    setPages(null);
    void load();
    const t = setInterval(load, 8000);
    return () => {
      alive = false;
      clearInterval(t);
    };
  }, [projectId]);

  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        Pages <span className="muted">{pages?.length ?? 0}</span>
      </div>
      {error && <div className="callout error small">{error}</div>}
      {pages?.length === 0 && <div className="muted small">None yet — ask Prime for a page (a form, a dashboard, a question box) you can share by link.</div>}
      {pages?.map((p) => (
        <div key={p.id} className="ppage" onClick={() => navigate(pagePath(projectId, p.id))}>
          <div className="ppage-top">
            <span className="strong ppage-title" title={p.title}>
              {p.title}
            </span>
            <span className="tag">v{p.current_version}</span>
          </div>
          <div className="muted tiny">
            {p.last_event ? <>last event {fmtRelative(p.last_event)}</> : <>no events yet</>} · updated {fmtRelative(p.updated_at)}
          </div>
        </div>
      ))}
    </div>
  );
}
