import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { hasRole, type ForgeEvent, type PageDetail } from "../api/types";
import { useAuth } from "../state/auth";
import { copyText, fmtRelative, fmtTime, navigate } from "../util/format";
import { DELETE_PAGE_CONFIRM, RenamePageModal } from "./PagesSection";
import { RowMenu } from "./ui/RowMenu";
import { useProjectName } from "../state/projectNames";
import { PageActivity } from "./PageActivity";
import { applyActivity, emptyActivity, noteSent, type Activity } from "../pages-runtime/activity";
import { useIsMobile } from "../util/mobile";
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
  const mobile = useIsMobile();
  // The details drawer: closed by default on phones, remembered on desktop.
  const [drawerPref, setDrawerPref] = useState<boolean | null>(null);
  const drawer = drawerPref ?? (mobile ? false : localStorage.getItem(SIDE_KEY) !== "0");
  const [activity, setActivity] = useState<Activity>(emptyActivity);
  const [viewing, setViewing] = useState<{ version: number; source: string } | null>(null);
  const [copied, setCopied] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const { me } = useAuth();
  const canManage = !me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin");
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
    setActivity(emptyActivity);
    setViewing(null);
    load();
    void api.pageEvents(projectId, pageId).then((r) => alive.current && setEvents(r.events)).catch(() => {});
    const es = new EventSource(`api/projects/${encodeURIComponent(projectId)}/pages/${encodeURIComponent(pageId)}/stream`);
    es.addEventListener("state", () => {
      setActivity((a) => applyActivity(a, "state", null));
      load();
    });
    es.addEventListener("source", () => {
      setActivity((a) => applyActivity(a, "source", null));
      load();
    });
    es.addEventListener("share", load);
    for (const name of ["activity", "agents", "delivery"]) {
      es.addEventListener(name, (e) => {
        try {
          setActivity((a) => applyActivity(a, name, JSON.parse((e as MessageEvent<string>).data)));
        } catch {
          /* ignore a bad payload */
        }
      });
    }
    es.addEventListener("event", (e) => {
      const ev = JSON.parse((e as MessageEvent<string>).data) as ForgeEvent;
      setEvents((l) => [...l.filter((x) => x.id !== ev.id), ev].slice(-50));
      setActivity((a) => noteSent(a, ev.id, ev.type, Date.parse(ev.ts) || Date.now()));
      load();
    });
    es.addEventListener("revoked", () => setError("This page was deleted."));
    return () => {
      alive.current = false;
      es.close();
    };
  }, [projectId, pageId, load]);

  const toggleSide = () => {
    const v = !drawer;
    setDrawerPref(v);
    // Phones always start closed; only the desktop choice is remembered.
    if (!mobile) localStorage.setItem(SIDE_KEY, v ? "1" : "0");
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
  const remove = async () => {
    if (!page || !confirm(DELETE_PAGE_CONFIRM(page.title))) return;
    try {
      await api.pageDelete(projectId, pageId);
      navigate(`#/projects/${encodeURIComponent(projectId)}`);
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

  // The server only sends the share link to users who may manage the page (operator+).
  const url = page.share_path ? shareUrl(page.share_path) : null;
  const sidePanel = (
    <aside className="pv-side">
      {url && (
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
      )}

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
    <div className="page-view">
      <div className="pv-head">
        <nav className="crumb" aria-label="Breadcrumb">
          <a className="crumb-project" href={`#/projects/${encodeURIComponent(projectId)}`} title={project?.name}>
            {project?.name ?? projectId}
          </a>
          <span className="crumb-sep">›</span>
          <a className="crumb-mid" href={`#/projects/${encodeURIComponent(projectId)}?section=pages`}>
            Pages
          </a>
          <span className="crumb-sep">›</span>
          <span className="crumb-last" title={page.title}>
            {page.title}
          </span>
        </nav>
        <span className="tag">v{page.current_version}</span>
        <div className="spacer" />
        <PageActivity activity={activity} />
        {canManage && (
          <RowMenu
            label={`Actions for ${page.title}`}
            items={[
              { key: "rename", text: "Rename…", onSelect: () => setRenaming(true) },
              { key: "delete", text: "Delete…", danger: true, onSelect: () => void remove() },
            ]}
          />
        )}
        <button className="btn small" onClick={toggleSide} aria-expanded={drawer}>
          {drawer ? "Hide details" : "Details"}
        </button>
      </div>
      {error && <div className="callout error small">{error}</div>}
      {renaming && (
        <RenamePageModal
          title={page.title}
          onClose={() => setRenaming(false)}
          onSave={async (t) => {
            setPage(await api.pageRename(projectId, pageId, t));
          }}
        />
      )}
      <div className={`pv-body${drawer ? " drawer-open" : ""}`}>
        {url ? (
        <iframe
          key={page.share_path}
          className="pv-frame"
          title={page.title}
          src={url}
          sandbox="allow-scripts allow-forms allow-popups"
          referrerPolicy="no-referrer"
        />
        ) : (
          <div className="callout">Viewing this page needs the operator role.</div>
        )}
        {drawer && sidePanel}
      </div>
    </div>
  );
}
