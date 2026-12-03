import { Icon } from "./Icon";
import { useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { PageSummary } from "../api/types";
import { hasRole } from "../api/types";
import { useAuth } from "../state/auth";
import { fmtRelative, navigate } from "../util/format";
import { Modal } from "./ui/Modal";
import { RowMenu } from "./ui/RowMenu";
import "./pages.css";

export function pagePath(projectId: string, pageId: string) {
  return `#/projects/${encodeURIComponent(projectId)}/pages/${encodeURIComponent(pageId)}`;
}

export const DELETE_PAGE_CONFIRM = (title: string) =>
  `Delete the page “${title}”?\n\nIts share link stops working at once, and its shared state, events and versions are removed. This cannot be undone.`;

/** Small modal that edits a page's title (the id and share link stay). */
export function RenamePageModal({ title, onClose, onSave }: { title: string; onClose: () => void; onSave: (title: string) => Promise<void> }) {
  const [value, setValue] = useState(title);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async () => {
    const t = value.trim();
    if (!t || t.length > 120) return setErr("Title must be 1-120 characters.");
    setBusy(true);
    try {
      await onSave(t);
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title="Rename page" onClose={onClose}>
      <div className="muted small">Only the title changes; the page id and share link stay the same.</div>
      <input
        autoFocus
        aria-label="Page title"
        value={value}
        maxLength={120}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && !busy && void submit()}
      />
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy || !value.trim()} onClick={() => void submit()}>
          Rename
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/** Project panel section: the project's interactive pages (docs/pages.md). */
export function PagesSection({ projectId }: { projectId: string }) {
  const { me } = useAuth();
  const canManage = !me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin");
  const [pages, setPages] = useState<PageSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [renaming, setRenaming] = useState<PageSummary | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const reload = () =>
    api
      .pages(projectId)
      .then((r) => (setPages(r.pages), setError(null)))
      .catch((e) => setError((e as Error).message));
  const remove = async (p: PageSummary) => {
    if (!confirm(DELETE_PAGE_CONFIRM(p.title))) return;
    try {
      await api.pageDelete(projectId, p.id);
      await reload();
    } catch (e) {
      setError((e as Error).message);
    }
  };

  // Opened through `#/projects/<id>?section=pages` (the page view's breadcrumb): bring the section into view.
  const wanted = pages !== null && /[?&]section=pages/.test(window.location.hash);
  useEffect(() => {
    if (wanted) root.current?.scrollIntoView({ block: "start" });
  }, [wanted]);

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
    <div className="pdetail-section" ref={root}>
      <div className="pdetail-h">
        <Icon name="pages" size={16} /> Pages <span className="muted">{pages?.length ?? 0}</span>
      </div>
      {error && <div className="callout error small">{error}</div>}
      {pages?.length === 0 && <div className="muted small">None yet — ask Prime for a page (a form, a dashboard, a question box) you can share by link.</div>}
      {pages?.map((p) => (
        <div key={p.id} className="ppage" onClick={() => navigate(pagePath(projectId, p.id))}>
          <div className="ppage-top">
            <Icon name="pages" size={20} />
            <span className="strong ppage-title" title={p.title}>
              {p.title}
            </span>
            <span className="tag">v{p.current_version}</span>
            {canManage && (
              <div onClick={(e) => e.stopPropagation()}>
                <RowMenu
                  label={`Actions for ${p.title}`}
                  items={[
                    { key: "rename", text: "Rename…", onSelect: () => setRenaming(p) },
                    { key: "delete", text: "Delete…", danger: true, onSelect: () => void remove(p) },
                  ]}
                />
              </div>
            )}
          </div>
          <div className="muted tiny">
            {p.last_event ? <>last event {fmtRelative(p.last_event)}</> : <>no events yet</>} · updated {fmtRelative(p.updated_at)}
          </div>
        </div>
      ))}
      {renaming && (
        <RenamePageModal
          title={renaming.title}
          onClose={() => setRenaming(null)}
          onSave={async (t) => {
            await api.pageRename(projectId, renaming.id, t);
            await reload();
          }}
        />
      )}
    </div>
  );
}
