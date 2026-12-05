import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { KnowledgeHit, KnowledgeNote, KnowledgeStatus } from "../api/types";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { Icon } from "../components/Icon";
import { backCrumb } from "../util/crumbs";
import { Markdown } from "../components/Markdown";
import { useAuth } from "../state/auth";
import { fmtRelative } from "../util/format";
import { navigate } from "../util/nav";
import { knowledgeHref, projectHref } from "../util/routes";
import {
  DEFAULT_FILTERS,
  ageText,
  authorText,
  feedbackText,
  listQuery,
  modelLine,
  noteBase,
  parseTags,
  refsText,
  runLink,
  snippetParts,
  statusLabel,
  type KnowledgeFilters,
} from "../util/knowledge";
import "./knowledge.css";

const STATUSES = ["active", "pending_approval", "rejected", "archived", "superseded", "all"];

/** The knowledge base of a project (`projectId`) or the global one (null): docs/knowledge.md. */
export function KnowledgePage({ projectId, initialNote = null }: { projectId: string | null; /** `?note=<id>`: open this note (a pin's link). */ initialNote?: string | null }) {
  const { canManagePrime: canManage } = useAuth();
  const global = projectId === null;
  const [f, setF] = useState<KnowledgeFilters>({ ...DEFAULT_FILTERS, scope: global ? "global" : "project" });
  const [notes, setNotes] = useState<KnowledgeHit[] | null>(null);
  const [status, setStatus] = useState<KnowledgeStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<{ id: string; scope: "project" | "global" } | null>(initialNote ? { id: initialNote, scope: projectId ? "project" : "global" } : null);
  // A link to another note while the page is open.
  useEffect(() => {
    if (initialNote) setOpen({ id: initialNote, scope: projectId ? "project" : "global" });
  }, [initialNote, projectId]);
  const seq = useRef(0);

  const load = useCallback(() => {
    const n = ++seq.current;
    const base = noteBase(projectId, global ? "global" : "project");
    api
      .knowledgeList(base, listQuery(f, global))
      .then((r) => n === seq.current && (setNotes(r.notes), setError(null)))
      .catch((e) => n === seq.current && setError((e as Error).message));
  }, [f, projectId, global]);

  // Live search: reload shortly after the filters stop changing.
  useEffect(() => {
    const t = setTimeout(load, f.q ? 220 : 0);
    return () => clearTimeout(t);
  }, [load, f.q]);

  useEffect(() => {
    api.knowledgeStatus().then(setStatus).catch(() => setStatus(null));
  }, []);

  const set = (patch: Partial<KnowledgeFilters>) => setF((cur) => ({ ...cur, ...patch }));
  const back = projectId ? projectHref(projectId) : "#/";
  const counts = global ? status?.global : status?.projects.find((p) => p.project === projectId)?.counts;

  return (
    <>
      <SurfaceHeader
        crumbs={backCrumb(projectId ?? "Projects", back)}
        icon={<Icon name="knowledge" size={20} />}
        title={global ? "Global knowledge" : "Knowledge"}
        subtitle={
          <>
            {modelLine(status)}
            {counts && (
              <>
                {" · "}
                {counts.active} active{counts.pending_approval ? `, ${counts.pending_approval} pending approval` : ""}
              </>
            )}
          </>
        }
      />
    <div className="page kb">

      <div className="kb-filters">
        <input className="kb-search" type="search" placeholder="Search notes (words, identifiers, questions)…" value={f.q} onChange={(e) => set({ q: e.target.value })} autoFocus />
        <div className="kb-filter-row">
          <input className="kb-tags" placeholder="tags (comma separated)" value={f.tags} onChange={(e) => set({ tags: e.target.value })} />
          {!global && (
            <select value={f.scope} onChange={(e) => set({ scope: e.target.value })} aria-label="Scope">
              <option value="project">this project</option>
              <option value="global">global</option>
              <option value="both">both</option>
            </select>
          )}
          <select value={f.status} onChange={(e) => set({ status: e.target.value })} aria-label="Status">
            {STATUSES.map((s) => (
              <option key={s} value={s}>
                {s === "all" ? "any status" : statusLabel(s)}
              </option>
            ))}
          </select>
          <label className="kb-check">
            <input type="checkbox" checked={f.staleOnly} onChange={(e) => set({ staleOnly: e.target.checked })} /> stale only
          </label>
          <label className="kb-check" title="Notes agents reported irrelevant more often than useful: they are rarely pushed into prompts">
            <input type="checkbox" checked={f.rareOnly} onChange={(e) => set({ rareOnly: e.target.checked })} /> rarely useful
          </label>
          <button className={`btn small ${f.status === "pending_approval" ? "primary" : ""}`} onClick={() => set({ status: f.status === "pending_approval" ? "active" : "pending_approval" })}>
            Pending approval{counts?.pending_approval ? ` (${counts.pending_approval})` : ""}
          </button>
        </div>
      </div>

      {error && <div className="callout error">{error}</div>}
      {notes === null && !error && <div className="muted pad">Loading…</div>}
      {notes?.length === 0 && (
        <div className="muted pad">
          {f.q || f.tags || f.staleOnly || f.rareOnly || f.status !== "active"
            ? "No notes match."
            : "No notes yet. The investigator records what it finds out (ask Prime to run the investigate pipeline)."}
        </div>
      )}
      <div className="kb-list">
        {notes?.map((n) => (
          <NoteCard key={`${n.scope}:${n.id}`} n={n} projectId={projectId} onOpen={() => setOpen({ id: n.id, scope: n.scope })} />
        ))}
      </div>

      {open && (
        <NoteDetail
          key={open.id}
          projectId={projectId}
          target={open}
          canManage={canManage}
          onClose={() => setOpen(null)}
          onChanged={(newId) => {
            if (newId) setOpen({ id: newId, scope: open.scope });
            load();
            api.knowledgeStatus().then(setStatus).catch(() => {});
          }}
          onGone={() => {
            setOpen(null);
            load();
          }}
        />
      )}
    </div>
    </>
  );
}

function Snippet({ text }: { text: string }) {
  return (
    <>
      {snippetParts(text).map((p, i) => (p.hit ? <mark key={i}>{p.text}</mark> : <span key={i}>{p.text}</span>))}
    </>
  );
}

function Provenance({ n, projectId }: { n: Pick<KnowledgeHit, "author" | "source" | "refs" | "created_at">; projectId: string | null }) {
  const refs = refsText(n.refs);
  return (
    <div className="kb-prov muted tiny">
      by {authorText(n)} · {fmtRelative(n.created_at)}
      {n.source.run_id && (
        <>
          {" · "}
          <a href={runLink(n.source.run_id)} onClick={(e) => e.stopPropagation()}>
            run {n.source.run_id.slice(0, 8)}
          </a>
        </>
      )}
      {n.source.project && n.source.project !== projectId && <> · from {n.source.project}</>}
      {refs && <> · {refs}</>}
    </div>
  );
}

function NoteCard({ n, projectId, onOpen }: { n: KnowledgeHit; projectId: string | null; onOpen: () => void }) {
  return (
    <div className={`kb-card ${n.status !== "active" ? "dim" : ""}`} onClick={onOpen} role="button" tabIndex={0} onKeyDown={(e) => e.key === "Enter" && onOpen()}>
      <div className="kb-card-top">
        <span className="strong kb-title">{n.title}</span>
        <span className={`tag kb-scope ${n.scope}`}>{n.scope}</span>
        {n.status !== "active" && <span className={`tag kb-status ${n.status}`}>{statusLabel(n.status)}</span>}
        {n.stale && (
          <span className="tag kb-stale" title="Files this note refers to changed since it was written">
            stale
          </span>
        )}
      </div>
      <div className="kb-snippet">
        <Snippet text={n.snippet} />
      </div>
      <div className="kb-tags-row">
        {n.tags.map((t) => (
          <span key={t} className="tag">
            {t}
          </span>
        ))}
      </div>
      <Provenance n={n} projectId={projectId} />
      <div className="muted tiny">
        {ageText(n.age_days)} · recalled {n.recall_count}×{feedbackText(n) ? ` · ${feedbackText(n)}` : ""}
      </div>
    </div>
  );
}

function NoteDetail({
  projectId,
  target,
  canManage,
  onClose,
  onChanged,
  onGone,
}: {
  projectId: string | null;
  target: { id: string; scope: "project" | "global" };
  canManage: boolean;
  onClose: () => void;
  onChanged: (newId?: string) => void;
  onGone: () => void;
}) {
  const base = noteBase(projectId, target.scope);
  const [note, setNote] = useState<KnowledgeNote | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [edit, setEdit] = useState<{ title: string; body: string; tags: string; files: string; commit: string } | null>(null);

  useEffect(() => {
    let alive = true;
    api
      .knowledgeNote(base, target.id)
      .then((r) => alive && setNote(r.note))
      .catch((e) => alive && setErr((e as Error).message));
    return () => {
      alive = false;
    };
  }, [base, target.id]);

  const act = async (fn: () => Promise<{ note?: KnowledgeNote } | unknown>, followId = false) => {
    setBusy(true);
    setErr(null);
    try {
      const r = (await fn()) as { note?: KnowledgeNote };
      setEdit(null);
      if (r?.note && followId) {
        setNote(r.note);
        onChanged(r.note.id !== target.id ? r.note.id : undefined);
      } else {
        onChanged();
      }
      if (r?.note) setNote(r.note);
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const startEdit = () =>
    note && setEdit({ title: note.title, body: note.body, tags: note.tags.join(", "), files: note.refs.files.join("\n"), commit: note.refs.commit ?? "" });

  const save = () =>
    edit &&
    act(
      () =>
        api.knowledgePatch(base, target.id, {
          title: edit.title,
          body: edit.body,
          tags: parseTags(edit.tags),
          refs: { files: edit.files.split("\n").map((s) => s.trim()).filter(Boolean), commit: edit.commit.trim() || undefined },
        }),
      true,
    );

  const setStatus = (s: string) => act(() => api.knowledgePatch(base, target.id, { status: s }));
  const remove = () => {
    if (!window.confirm("Delete this note for good? (Archive keeps it.)")) return;
    setBusy(true);
    api
      .knowledgeDelete(base, target.id)
      .then(onGone)
      .catch((e) => (setErr((e as Error).message), setBusy(false)));
  };

  return (
    <div className="kb-detail-back" onMouseDown={onClose}>
      <div className="kb-detail" role="dialog" aria-modal="true" onMouseDown={(e) => e.stopPropagation()}>
        <div className="kb-detail-head">
          <span className="strong">{note?.title ?? "Note"}</span>
          <div className="spacer" />
          <button className="btn ghost small" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </div>
        {err && <div className="callout error">{err}</div>}
        {!note && !err && <div className="muted pad">Loading…</div>}
        {note && !edit && (
          <>
            <div className="kb-card-top">
              <span className={`tag kb-scope ${note.scope}`}>{note.scope}</span>
              <span className={`tag kb-status ${note.status}`}>{statusLabel(note.status)}</span>
              {note.stale && <span className="tag kb-stale">stale: referenced files changed</span>}
              {note.tags.map((t) => (
                <span key={t} className="tag">
                  {t}
                </span>
              ))}
            </div>
            <Provenance n={note} projectId={projectId} />
            <div className="muted tiny">
              updated {fmtRelative(note.updated_at)} · {ageText(note.age_days)} · recalled {note.recall_count}×{note.last_recalled_at ? ` (last ${fmtRelative(note.last_recalled_at)})` : ""}{feedbackText(note) ? ` · ${feedbackText(note)}` : ""}
            </div>
            {note.meta.reject_reason && <div className="callout warn small">Rejected: {note.meta.reject_reason}</div>}
            {note.meta.archive_reason && <div className="callout small">Archived by a consolidation: {note.meta.archive_reason}</div>}
            {note.meta.merged_from && note.meta.merged_from.length > 0 && <div className="muted small">Merged from {note.meta.merged_from.length + (note.supersedes ? 1 : 0)} notes</div>}
            {note.status === "pending_approval" && <div className="callout warn small">An agent proposed this global note. It is not recalled until it is approved.</div>}
            {note.superseded_by && (
              <div className="callout small">
                Replaced by a newer revision:{" "}
                <a href="#" onClick={(e) => (e.preventDefault(), onChanged(note.superseded_by))}>
                  {note.superseded_by.slice(0, 8)}
                </a>
              </div>
            )}
            <Markdown text={note.body} className="kb-body" />
            {note.history && note.history.length > 1 && (
              <details className="kb-history">
                <summary className="muted small">{note.history.length} revisions (oldest first)</summary>
                {note.history.map((h) => (
                  <div key={h.id} className="small">
                    <a href="#" onClick={(e) => (e.preventDefault(), onChanged(h.id))}>
                      {h.id.slice(0, 8)}
                    </a>{" "}
                    <span className="muted">
                      {statusLabel(h.status)} · {fmtRelative(h.updated_at)} · {h.title}
                    </span>
                  </div>
                ))}
              </details>
            )}
            {canManage && (
              <div className="kb-actions">
                {note.status === "pending_approval" && (
                  <>
                    <button className="btn primary small" disabled={busy} onClick={() => setStatus("active")}>
                      Approve
                    </button>
                    <button className="btn small" disabled={busy} onClick={() => setStatus("rejected")}>
                      Reject
                    </button>
                  </>
                )}
                {note.status !== "superseded" && (
                  <button className="btn small" disabled={busy} onClick={startEdit}>
                    Edit
                  </button>
                )}
                {note.status === "active" && (
                  <button className="btn small" disabled={busy} onClick={() => setStatus("archived")}>
                    Archive
                  </button>
                )}
                {(note.status === "archived" || note.status === "rejected") && (
                  <button className="btn small" disabled={busy} onClick={() => setStatus("active")}>
                    {note.status === "archived" ? "Unarchive" : "Restore"}
                  </button>
                )}
                {note.scope === "project" && note.status === "active" && projectId && (
                  <button className="btn small" disabled={busy} onClick={() => void act(() => api.knowledgePromote(projectId, note.id))} title="Copy to the global knowledge base (your promotion is the approval)">
                    Promote to global
                  </button>
                )}
                <div className="spacer" />
                <button className="btn danger small" disabled={busy} onClick={remove}>
                  Delete
                </button>
              </div>
            )}
          </>
        )}
        {note && edit && (
          <div className="form kb-edit">
            <label className="field">
              <span className="field-label">title</span>
              <input value={edit.title} onChange={(e) => setEdit({ ...edit, title: e.target.value })} maxLength={200} />
            </label>
            <label className="field">
              <span className="field-label">body (Markdown)</span>
              <textarea rows={12} value={edit.body} onChange={(e) => setEdit({ ...edit, body: e.target.value })} />
            </label>
            <label className="field">
              <span className="field-label">tags</span>
              <input value={edit.tags} onChange={(e) => setEdit({ ...edit, tags: e.target.value })} />
            </label>
            <label className="field">
              <span className="field-label">files it is about (one per line)</span>
              <textarea rows={3} value={edit.files} onChange={(e) => setEdit({ ...edit, files: e.target.value })} />
            </label>
            <label className="field">
              <span className="field-label">commit</span>
              <input value={edit.commit} onChange={(e) => setEdit({ ...edit, commit: e.target.value })} />
            </label>
            <div className="muted tiny">Saving an edit writes a new revision; the old text stays in the history.</div>
            <div className="kb-actions">
              <button className="btn primary small" disabled={busy || !edit.title.trim() || !edit.body.trim()} onClick={() => void save()}>
                Save
              </button>
              <button className="btn small" disabled={busy} onClick={() => setEdit(null)}>
                Cancel
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

export function openKnowledge(projectId?: string) {
  navigate(knowledgeHref(projectId));
}
