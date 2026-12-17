import { SurfaceHeader } from "./ui/SurfaceHeader";
import { projectCrumbs } from "../util/crumbs";
import { useCallback, useEffect, useRef, useState } from "react";
import { api, attachmentUrl, subscribePage } from "../api/client";
import { type ForgeEvent, type PageDetail } from "../api/types";
import { useAuth } from "../state/auth";
import { usePageHost } from "../state/usePageHost";
import { usePageSpeech } from "../state/usePageSpeech";
import { PageSpeechBar } from "./PageSpeechBar";
import { fileIcon, formatSize, ICON_BADGE } from "../util/attachments";
import { copyText, fmtRelative, fmtTime } from "../util/format";
import { navigate } from "../util/nav";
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
  const { canManagePrime: canManage } = useAuth();
  const alive = useRef(true);
  const frame = useRef<HTMLIFrameElement>(null);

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
    const unsubscribe = subscribePage(projectId, pageId, {
      onChange: (what) => {
        if (what !== "share") setActivity((a) => applyActivity(a, what, null));
        load();
      },
      onActivity: (name, data) => setActivity((a) => applyActivity(a, name, data)),
      onEvent: (ev) => {
        setEvents((l) => [...l.filter((x) => x.id !== ev.id), ev].slice(-50));
        setActivity((a) => noteSent(a, ev.id, ev.type, Date.parse(ev.ts) || Date.now()));
        load();
      },
      onRevoked: () => setError("This page was deleted."),
    });
    return () => {
      alive.current = false;
      unsubscribe();
    };
  }, [projectId, pageId, load]);

  // The framed page can only upload through us (its sandbox has no session and no network beyond its own link).
  // Dictation too: only the Forge UI touches the microphone, the page gets text (docs/design/page-speech.md).
  const announceRef = useRef<() => void>(() => {});
  const speech = usePageSpeech(frame, announceRef);
  const host = usePageHost(projectId, pageId, frame, page?.attachment_limits, load, speech);
  announceRef.current = host.announce;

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
    if (!page || !confirm(DELETE_PAGE_CONFIRM(page.title, page.attachments?.length ?? 0))) return;
    try {
      await api.pageDelete(projectId, pageId);
      navigate(`#/projects/${encodeURIComponent(projectId)}`);
    } catch (e) {
      setError((e as Error).message);
    }
  };
  const removeFile = async (a: { id: string; name: string; sent: boolean }) => {
    const warn = a.sent ? "\n\nAn agent already received this file; its copy in old events will show as deleted." : "";
    if (!confirm(`Remove “${a.name}” from this page?${warn}`)) return;
    try {
      await api.deletePageAttachment(projectId, pageId, a.id, true);
      load();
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

      {page.attachments && (
        <div className="pv-sec">
          <div className="pdetail-h">
            Attachments <span className="muted">{page.attachments.length}</span>
          </div>
          {page.attachments.length === 0 && <div className="muted small">Files uploaded through this page appear here.</div>}
          {page.attachments.map((a) => (
            <div key={a.id} className="pv-att">
              <div className="pv-att-top">
                <span className="tag" title={a.media_type}>
                  {ICON_BADGE[fileIcon(a.name, a.kind)]}
                </span>
                <span className="strong small pv-att-name" title={a.name}>
                  {a.name}
                </span>
                <span className="muted tiny">{formatSize(a.size)}</span>
                <span className={`tag${a.sent ? "" : " tag-warn"}`}>{a.sent ? "sent" : "not sent yet"}</span>
              </div>
              <div className="pv-row">
                <span className="muted tiny" title={fmtTime(a.uploaded_at)}>
                  {a.uploaded_by} · {fmtRelative(a.uploaded_at)}
                </span>
                <div className="spacer" />
                {canManage && (
                  <a className="link small" href={attachmentUrl(projectId, a.id)} download={a.name}>
                    download
                  </a>
                )}
                <button className="link small" onClick={() => void removeFile(a)}>
                  remove
                </button>
              </div>
            </div>
          ))}
          {page.attachment_limits && (
            <div className="muted tiny">
              Room left: {page.attachment_limits.remaining_files} files, {formatSize(page.attachment_limits.remaining_bytes)}
            </div>
          )}
        </div>
      )}

      <div className="pv-sec">
        <div className="pdetail-h">Dictation</div>
        <div className="muted small">
          {speech.supported
            ? speech.engine === "local"
              ? "Engine: Forge's local engine. Your voice goes to this Forge server only and is turned into text on its machine; it is never stored, and the page only gets text."
              : "Engine: your browser's speech recognition (audio may go to Google, Microsoft or Apple). Forge stores no audio; the page only gets text."
            : speech.unsupportedReason}
        </div>
        {speech.available.length > 1 && (
          <label className="pv-row small">
            <span className="muted">Use</span>
            <select aria-label="Dictation engine" value={speech.engine ?? ""} disabled={speech.view.phase !== "idle"} onChange={(e) => speech.chooseEngine(e.target.value as "local" | "browser")}>
              <option value="local">On this Forge machine (private)</option>
              <option value="browser">Browser (audio goes to Google, Microsoft or Apple)</option>
            </select>
          </label>
        )}
        {speech.supported && speech.hasConsent() && (
          <div className="pv-row">
            <button className="btn small" onClick={speech.forget}>
              Forget my choice
            </button>
          </div>
        )}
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
    <div className="page-view">
      <SurfaceHeader
        className="pv-head"
        crumbs={projectCrumbs(projectId, project?.name, false, { label: "Pages", href: `#/projects/${encodeURIComponent(projectId)}?section=pages` })}
        title={page.title}
        titleTip={page.title}
        badges={<span className="tag">v{page.current_version}</span>}
        actions={
          <>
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
          </>
        }
      />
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
        {url && <PageSpeechBar speech={speech} title={page.title} />}
        {url ? (
        <iframe
          key={page.share_path}
          ref={frame}
          onLoad={host.onFrameLoad}
          className="pv-frame"
          title={page.title}
          src={url}
          sandbox="allow-scripts allow-forms allow-popups"
          allow="microphone 'none'; camera 'none'"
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
