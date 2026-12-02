import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { ForgeEvent, PageDetail } from "../api/types";
import { copyText, fmtRelative, fmtTime } from "../util/format";
import { useProjectName } from "./RunCrumb";
import "./pages.css";

/** Absolute URL of the public page link (works under any prefix such as /forge/). */
export function shareUrl(sharePath: string): string {
  return new URL(sharePath, window.location.href.split("#")[0]).href;
}

const SIDE_KEY = "forge.pageSide";

/**
 * `#/projects/<id>/pages/<page>`: the page in a sandboxed iframe (opaque origin, no
 * Forge session) plus a side panel: share link, versions, live events, shared state.
 */
export function PageView({ projectId, pageId }: { projectId: string; pageId: string }) {
  const project = useProjectName(projectId);
  const [page, setPage] = useState<PageDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [events, setEvents] = useState<ForgeEvent[]>([]);
  const [side, setSide] = useState(() => localStorage.getItem(SIDE_KEY) !== "0");
  const [mobileSide, setMobileSide] = useState(false);
  const [viewing, setViewing] = useState<{ version: number; source: string } | null>(null);
  const [copied, setCopied] = useState(false);
  const alive = useRef(true);

  const load = useCallback(() => {
    api
      .page(projectId, pageId)
      .then((p) => alive.current && (setPage(p), setError(null)))
      .catch((e) => alive.current && setError((e as Error).message));
  }, [projectId, pageId]);

  useEffect(() => {
    alive.current = true;
    setPage(null);
    setEvents([]);
    setViewing(null);
    load();
    void api.pageEvents(projectId, pageId).then((r) => alive.current && setEvents(r.events)).catch(() => {});
    const es = new EventSource(`api/projects/${encodeURIComponent(projectId)}/pages/${encodeURIComponent(pageId)}/stream`);
    es.addEventListener("state", load);
    es.addEventListener("source", load);
    es.addEventListener("share", load);
    es.addEventListener("event", (e) => {
      const ev = JSON.parse((e as MessageEvent<string>).data) as ForgeEvent;
      setEvents((l) => [...l.filter((x) => x.id !== ev.id), ev].slice(-50));
      load();
    });
    es.addEventListener("revoked", () => setError("This page was deleted."));
    return () => {
      alive.current = false;
      es.close();
    };
  }, [projectId, pageId, load]);

  const toggleSide = () => {
    const v = !side;
    setSide(v);
    localStorage.setItem(SIDE_KEY, v ? "1" : "0");
  };

  const regenerate = async () => {
    if (!confirm("Create a new link? Everyone who has the old link loses access immediately.")) return;
    try {
      setPage(await api.pageRegenerate(projectId, pageId));
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const rollback = async (v: number) => {
    if (!confirm(`Roll back to version ${v}? This creates a new version with its source.`)) return;
    try {
      setPage(await api.pageRollback(projectId, pageId, v));
      setViewing(null);
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const view = async (v: number) => {
    try {
      setViewing(await api.pageVersion(projectId, pageId, v));
    } catch (e) {
      setError((e as Error).message);
    }
  };

  if (error && !page) {
    return (
      <div className="page">
        <div className="callout error">{error}</div>
        <a href={`#/projects/${encodeURIComponent(projectId)}`}>← back to the project</a>
      </div>
    );
  }
  if (!page) return <div className="muted pad">Loading…</div>;

  const url = shareUrl(page.share_path);
  const sidePanel = (
    <aside className={`pv-side${mobileSide ? " open" : ""}`}>
      <div className="pv-sec">
        <div className="pdetail-h">Share link</div>
        <div className="muted small">Anyone with this link can open the page (no login).</div>
        <input className="pv-link mono" readOnly value={url} onFocus={(e) => e.currentTarget.select()} />
        <div className="pv-row">
          <button
            className="btn small"
            onClick={() => {
              copyText(url);
              setCopied(true);
              setTimeout(() => setCopied(false), 1500);
            }}
          >
            {copied ? "Copied" : "Copy"}
          </button>
          <a className="btn small" href={url} target="_blank" rel="noreferrer">
            Open
          </a>
          <button className="btn small danger" onClick={() => void regenerate()}>
            Regenerate…
          </button>
        </div>
        <div className="muted tiny">Events go to: {page.targets.map((t) => (typeof t === "string" ? t : `worker:${t.worker}`)).join(", ") || "nobody"}</div>
      </div>

      <div className="pv-sec">
        <div className="pdetail-h">
          Versions <span className="muted">{page.versions.length}</span>
        </div>
        {[...page.versions].reverse().map((v) => (
          <div key={v.version} className="pv-ver">
            <span className="mono">v{v.version}</span>
            {v.version === page.current_version && <span className="tag">current</span>}
            <span className="muted tiny">{v.modified ? fmtRelative(v.modified) : ""}</span>
            <div className="spacer" />
            <button className="link small" onClick={() => void view(v.version)}>
              view
            </button>
            {v.version !== page.current_version && (
              <button className="link small" onClick={() => void rollback(v.version)}>
                roll back
              </button>
            )}
          </div>
        ))}
        {viewing && (
          <div className="pv-src">
            <div className="pv-row">
              <span className="small strong">v{viewing.version} source</span>
              <div className="spacer" />
              <button className="link small" onClick={() => setViewing(null)}>
                close
              </button>
            </div>
            <pre className="mono tiny">{viewing.source}</pre>
          </div>
        )}
      </div>

      <div className="pv-sec">
        <div className="pdetail-h">
          Recent events <span className="muted">{events.length}</span>
        </div>
        {events.length === 0 && <div className="muted small">Nothing yet.</div>}
        {[...events].reverse().map((e) => (
          <div key={e.id} className={`pv-ev${e.type === "page.error" ? " err" : ""}`}>
            <div className="pv-ev-top">
              <span className="mono strong">{e.type}</span>
              <span className="muted tiny" title={fmtTime(e.ts)}>
                {fmtRelative(e.ts)}
              </span>
              {e.actor && <span className="muted tiny">{e.actor.name}</span>}
            </div>
            {e.data != null && <pre className="mono tiny">{JSON.stringify(e.data, null, 1)}</pre>}
          </div>
        ))}
      </div>

      <div className="pv-sec">
        <div className="pdetail-h">Shared state</div>
        <pre className="mono tiny pv-state">{JSON.stringify(page.state, null, 2)}</pre>
      </div>
    </aside>
  );

  return (
    <div className={`page-view${side ? "" : " no-side"}`}>
      <div className="pv-head">
        <nav className="crumb" aria-label="Breadcrumb">
          <a className="crumb-project" href={`#/projects/${encodeURIComponent(projectId)}`}>
            {project?.name ?? projectId}
          </a>
          <span className="crumb-sep">›</span>
          <span className="crumb-last">{page.title}</span>
        </nav>
        <span className="tag">v{page.current_version}</span>
        <div className="spacer" />
        <button className="btn small desk-only" onClick={toggleSide}>
          {side ? "Hide panel" : "Show panel"}
        </button>
        <button className="btn small pv-mob-toggle" onClick={() => setMobileSide((v) => !v)}>
          {mobileSide ? "Page" : "Details"}
        </button>
      </div>
      {error && <div className="callout error small">{error}</div>}
      <div className={`pv-body${mobileSide ? " show-side" : ""}`}>
        <iframe
          key={page.share_path}
          className="pv-frame"
          title={page.title}
          src={url}
          sandbox="allow-scripts allow-forms allow-popups"
          referrerPolicy="no-referrer"
        />
        {(side || mobileSide) && sidePanel}
      </div>
    </div>
  );
}
