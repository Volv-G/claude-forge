import { useCallback, useEffect, useMemo, useState } from "react";
import { api } from "../api/client";
import type { LibraryEntry, ProjectSummary, SharedMeta } from "../api/types";
import { SurfaceHeader } from "../components/ui/SurfaceHeader";
import { Modal } from "../components/ui/Modal";
import { Icon } from "../components/Icon";
import { useAuth } from "../state/auth";
import { lineDiff } from "../util/diff";
import { fmtRelative } from "../util/format";
import { navigate } from "../util/nav";
import { backCrumb } from "../util/crumbs";
import { libraryHref, pipelineHref, projectHref } from "../util/routes";
import {
  SCOPE_LABEL,
  comparisonText,
  entryActions,
  entryMarkers,
  filterEntries,
  ownerText,
  sameName,
  scopeBadge,
  sharedTag,
  type LibraryFilter,
} from "../util/library";
import "./library.css";

/** The text of an entry, read in the view it was listed in. */
async function entryText(projectId: string | null, e: LibraryEntry): Promise<string> {
  const d = projectId ? await api.projectPipeline(projectId, e.canonical) : await api.pipeline(e.canonical);
  return d.yaml;
}

function DiffView({ a, b, label }: { a: string; b: string; label: string }) {
  const diff = useMemo(() => lineDiff(a, b), [a, b]);
  const changed = diff.some((l) => l.kind !== "same");
  return (
    <>
      {!changed && <div className="muted small">No differences.</div>}
      <pre className="lib-diff" aria-label={label}>
        {diff.map((l, i) => (
          <div key={i} className={`lib-line ${l.kind}`}>
            <span className="lib-mark" aria-hidden="true">{l.kind === "add" ? "+" : l.kind === "del" ? "−" : " "}</span>
            {l.text || " "}
          </div>
        ))}
      </pre>
    </>
  );
}

/** Diff an entry against another entry of the same name (default: the built-in). */
function DiffModal({ projectId, entry, all, onClose }: { projectId: string | null; entry: LibraryEntry; all: LibraryEntry[]; onClose: () => void }) {
  const others = sameName(entry, all).filter((o) => o.kind === "pipeline");
  const [other, setOther] = useState<string>(others.find((o) => o.scope === "builtin")?.canonical ?? others[0]?.canonical ?? "");
  const [texts, setTexts] = useState<{ a: string; b: string } | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    const o = others.find((x) => x.canonical === other);
    if (!o) return;
    setTexts(null);
    Promise.all([entryText(projectId, o), entryText(projectId, entry)])
      .then(([a, b]) => setTexts({ a, b }))
      .catch((e) => setErr((e as Error).message));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [other, entry.canonical, projectId]);
  return (
    <Modal title={`Diff · ${entry.canonical}`} onClose={onClose} className="modal-wide">
      <div className="lib-row">
        <span className="muted small">against</span>
        <select value={other} onChange={(e) => setOther(e.target.value)} aria-label="Compare with">
          {others.map((o) => (
            <option key={o.canonical} value={o.canonical}>
              {o.canonical}
            </option>
          ))}
        </select>
        <span className="muted small">(− {other}, + {entry.canonical})</span>
      </div>
      {err && <div className="callout error">{err}</div>}
      {!texts && !err && <div className="muted">Loading…</div>}
      {texts && <DiffView a={texts.a} b={texts.b} label={`Diff of ${entry.canonical} against ${other}`} />}
    </Modal>
  );
}

function PublishModal({ projectId, entry, onClose, onDone }: { projectId: string; entry: LibraryEntry; onClose: () => void; onDone: () => void }) {
  const [notes, setNotes] = useState("");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ error?: string; ok?: string; warnings?: string[] } | null>(null);
  const go = async () => {
    setBusy(true);
    try {
      const yaml = await entryText(projectId, entry);
      const p = await api.publishShared(entry.name, { yaml, notes });
      setMsg({ ok: p.unchanged ? `Unchanged: ${p.canonical} already has this text.` : `Published ${p.canonical}.`, warnings: p.warnings.map((w) => `${w.path}: ${w.message}`) });
      onDone();
    } catch (e) {
      setMsg({ error: (e as Error).message });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal title={`Publish ${entry.name} to shared`} onClose={onClose}>
      <p className="small muted">
        Publishes this project's copy as a new shared version that every project can use. Projects follow the latest version unless they pin
        one. Names of built-in or library pipelines need <code>shadow</code> (ask the overseer or use the API).
      </p>
      <textarea className="lib-notes" placeholder="What changed in this version (notes)" value={notes} onChange={(e) => setNotes(e.target.value)} rows={3} />
      {msg?.error && <div className="callout error small lib-pre">{msg.error}</div>}
      {msg?.ok && <div className="callout small">{msg.ok}</div>}
      {msg?.warnings?.map((w) => (
        <div key={w} className="warn small">
          ⚠ {w}
        </div>
      ))}
      <div className="modal-actions">
        <div className="spacer" />
        <button className="btn" onClick={onClose}>
          Close
        </button>
        {!msg?.ok && (
          <button className="btn primary" disabled={busy} onClick={go}>
            Publish
          </button>
        )}
      </div>
    </Modal>
  );
}

/** Copy an entry into the project; if the project has a copy already, the diff comes first. */
function CopyModal({ projectId, entry, all, onClose, onDone }: { projectId: string; entry: LibraryEntry; all: LibraryEntry[]; onClose: () => void; onDone: () => void }) {
  const existing = all.find((o) => o.scope === "project" && o.name === entry.name);
  const [texts, setTexts] = useState<{ cur: string; next: string } | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  useEffect(() => {
    Promise.all([existing ? entryText(projectId, existing) : Promise.resolve(""), entryText(projectId, entry)])
      .then(([cur, next]) => setTexts({ cur, next }))
      .catch((e) => setErr((e as Error).message));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectId, entry.canonical]);
  const save = async () => {
    if (!texts) return;
    try {
      const r = await api.saveProjectPipeline(projectId, entry.name, texts.next);
      setDone(`Saved as the project copy \`${r.saved}\`${r.warnings.length ? ` (${r.warnings.length} warnings)` : ""}.`);
      onDone();
    } catch (e) {
      setErr((e as Error).message);
    }
  };
  return (
    <Modal title={`Copy ${entry.canonical} to ${projectId}`} onClose={onClose} className="modal-wide">
      {existing ? (
        <p className="small">This project already has a copy of <span className="mono">{entry.name}</span>; saving replaces it. Changes:</p>
      ) : (
        <p className="small">The copy becomes this project's <span className="mono">{entry.name}</span> and wins over every other scope in this project.</p>
      )}
      {err && <div className="callout error small lib-pre">{err}</div>}
      {done && <div className="callout small">{done}</div>}
      {!texts && !err && <div className="muted">Loading…</div>}
      {texts && existing && <DiffView a={texts.cur} b={texts.next} label="Changes to the project copy" />}
      <div className="modal-actions">
        <div className="spacer" />
        <button className="btn" onClick={onClose}>
          Close
        </button>
        {!done && (
          <button className="btn primary" disabled={!texts} onClick={save}>
            {existing ? "Replace project copy" : "Copy to project"}
          </button>
        )}
      </div>
    </Modal>
  );
}

/** The versions of a shared name: publisher, time, notes; pin one (project view) or delete (admin). */
function VersionsModal({ projectId, entry, admin, onClose, onDone }: { projectId: string | null; entry: LibraryEntry; admin: boolean; onClose: () => void; onDone: () => void }) {
  const [meta, setMeta] = useState<SharedMeta | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const load = useCallback(() => {
    api.sharedMeta(entry.name).then(setMeta).catch((e) => setErr((e as Error).message));
  }, [entry.name]);
  useEffect(load, [load]);
  const act = async (f: () => Promise<unknown>) => {
    setErr(null);
    try {
      await f();
      load();
      onDone();
    } catch (e) {
      setErr((e as Error).message);
    }
  };
  return (
    <Modal title={`Versions · shared/${entry.name}`} onClose={onClose} className="modal-wide">
      {meta && (
        <div className="small muted">
          owner {ownerText(meta.owner)} · latest {meta.latest ? `v${meta.latest}` : "none"}
          {meta.pinned_by.length > 0 && <> · pinned by {meta.pinned_by.map((p) => `${p.project} (v${p.version})`).join(", ")}</>}
          {admin && meta.versions.length === 0 && (
            <>
              {" "}
              <button
                className="btn small danger"
                onClick={() => window.confirm(`Remove shared/${entry.name} and its owner? Anyone may then publish this name.`) && act(() => api.deleteShared(entry.name, null, { purge: true }))}
              >
                Remove name
              </button>
            </>
          )}
        </div>
      )}
      {err && <div className="callout error small lib-pre">{err}</div>}
      {!meta && !err && <div className="muted">Loading…</div>}
      {meta && (
        <table className="table">
          <thead>
            <tr>
              <th>version</th>
              <th>published</th>
              <th>by</th>
              <th>notes</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {[...meta.versions].reverse().map((v) => (
              <tr key={v.version}>
                <td className="mono">
                  v{v.version}
                  {v.version === meta.latest && <span className="lib-tag">latest</span>}
                  {entry.pinned === v.version && <span className="lib-tag">pinned</span>}
                </td>
                <td title={v.published_at}>{fmtRelative(v.published_at)}</td>
                <td>
                  {v.published_by.name}
                  {v.published_by.project ? ` (${v.published_by.project})` : ""}
                </td>
                <td className="small">{v.notes}</td>
                <td className="lib-actions">
                  <a className="btn small" href={pipelineHref(projectId, `shared/${entry.name}@${v.version}`)}>
                    Open
                  </a>
                  {admin && projectId && entry.pinned !== v.version && (
                    <button className="btn small" onClick={() => act(() => api.pinShared(projectId, entry.name, v.version))}>
                      Pin
                    </button>
                  )}
                  {admin && (
                    <button
                      className="btn small danger"
                      onClick={() => window.confirm(`Delete shared/${entry.name}@${v.version}? Runs that pinned or named it will fail.`) && act(() => api.deleteShared(entry.name, v.version))}
                    >
                      Delete
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </Modal>
  );
}

type Dialog = { kind: "diff" | "publish" | "copy" | "versions"; entry: LibraryEntry } | null;

/** Every pipeline and component Forge knows, by scope (docs/design/pipeline-library.md). */
export function LibraryPage({ projectId, initialName = null }: { projectId: string | null; initialName?: string | null }) {
  const { can } = useAuth();
  const admin = can("admin");
  const [entries, setEntries] = useState<LibraryEntry[] | null>(null);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const [f, setF] = useState<LibraryFilter>({ scope: "all", kind: "all", text: initialName ?? "" });
  const [dialog, setDialog] = useState<Dialog>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const load = useCallback(() => {
    api
      .library(projectId)
      .then((r) => setEntries(r.pipelines))
      .catch((e) => setErr((e as Error).message));
  }, [projectId]);
  useEffect(load, [load]);
  useEffect(() => {
    api.projects().then(setProjects).catch(() => setProjects([]));
  }, []);

  const shown = useMemo(() => filterEntries(entries ?? [], f), [entries, f]);
  const set = (patch: Partial<LibraryFilter>) => setF((cur) => ({ ...cur, ...patch }));
  const pin = async (e: LibraryEntry, version: number | null) => {
    if (!projectId) return;
    try {
      await api.pinShared(projectId, e.name, version);
      setNotice(version === null ? `${e.name} follows the latest shared version.` : `${e.name} is pinned to v${version}.`);
      load();
    } catch (x) {
      setErr((x as Error).message);
    }
  };

  return (
    <>
      <SurfaceHeader
        crumbs={projectId ? backCrumb(projectId, projectHref(projectId)) : undefined}
        icon={<Icon name="pipelines" size={20} />}
        title="Pipeline library"
        subtitle={projectId ? `as project ${projectId} sees it: project > shared > library > built-in` : "every scope, without a project (shared at the latest versions)"}
      />
      <div className="page lib">
        <div className="lib-filters">
          <select value={projectId ?? ""} onChange={(e) => navigate(libraryHref(e.target.value || null))} aria-label="View">
            <option value="">No project (neutral view)</option>
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name} ({p.id})
              </option>
            ))}
          </select>
          <select value={f.scope} onChange={(e) => set({ scope: e.target.value as LibraryFilter["scope"] })} aria-label="Scope">
            <option value="all">all scopes</option>
            {(["project", "shared", "library", "builtin"] as const).map((s) => (
              <option key={s} value={s}>
                {SCOPE_LABEL[s]}
              </option>
            ))}
          </select>
          <select value={f.kind} onChange={(e) => set({ kind: e.target.value as LibraryFilter["kind"] })} aria-label="Kind">
            <option value="all">pipelines and components</option>
            <option value="pipeline">pipelines</option>
            <option value="component">components</option>
          </select>
          <input type="search" placeholder="Filter by name or description" value={f.text} onChange={(e) => set({ text: e.target.value })} />
        </div>
        {err && <div className="callout error lib-pre">{err}</div>}
        {notice && <div className="callout small">{notice}</div>}
        {!entries && !err && <div className="muted">Loading…</div>}
        {entries && (
          <table className="table lib-table">
            <thead>
              <tr>
                <th>name</th>
                <th>scope</th>
                <th>owner</th>
                <th>status</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {shown.map((e) => {
                const badge = scopeBadge(e);
                const tag = sharedTag(e);
                const cmp = comparisonText(e.compared_to_builtin);
                const actions = entryActions(e, entries, { admin, projectId });
                return (
                  <tr key={e.canonical} className={e.effective ? "" : "lib-shadowed"}>
                    <td>
                      {e.kind === "pipeline" ? (
                        <a className="mono strong" href={pipelineHref(projectId, e.canonical)}>
                          {e.name}
                        </a>
                      ) : (
                        <span className="mono strong">{e.name}</span>
                      )}
                      {e.kind === "component" && <span className="lib-tag">component</span>}
                      {e.description && <div className="muted small lib-desc">{e.description}</div>}
                    </td>
                    <td>
                      <span className={`lib-badge lib-${badge.tone}`}>{badge.label}</span>
                      {tag && <span className="lib-tag">{tag}</span>}
                    </td>
                    <td className="small">{ownerText(e.owner)}</td>
                    <td className="small">
                      {entryMarkers(e, entries).map((m) => (
                        <span key={m} className={`lib-marker ${m === "effective" ? "ok" : ""}`}>
                          {m}
                        </span>
                      ))}
                      {cmp && <span className="lib-marker">{cmp}</span>}
                      {e.problems.length > 0 && (
                        <span className="warn" title={e.problems.join("\n")}>
                          ⚠ {e.problems.length}
                        </span>
                      )}
                    </td>
                    <td className="lib-actions">
                      {actions.includes("diff_builtin") && (
                        <button className="btn small" onClick={() => setDialog({ kind: "diff", entry: e })}>
                          Diff
                        </button>
                      )}
                      {actions.includes("versions") && (
                        <button className="btn small" onClick={() => setDialog({ kind: "versions", entry: e })}>
                          Versions
                        </button>
                      )}
                      {actions.includes("publish") && projectId && (
                        <button className="btn small" onClick={() => setDialog({ kind: "publish", entry: e })}>
                          Publish to shared
                        </button>
                      )}
                      {actions.includes("copy") && (
                        <button className="btn small" onClick={() => setDialog({ kind: "copy", entry: e })}>
                          Copy to project
                        </button>
                      )}
                      {actions.includes("follow_latest") && (
                        <button className="btn small" onClick={() => pin(e, null)}>
                          Follow latest
                        </button>
                      )}
                      {actions.includes("pin") && e.version !== undefined && (
                        <button className="btn small" onClick={() => pin(e, e.version!)} title="Keep this project on this version">
                          Pin v{e.version}
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
      {dialog?.kind === "diff" && entries && <DiffModal projectId={projectId} entry={dialog.entry} all={entries} onClose={() => setDialog(null)} />}
      {dialog?.kind === "publish" && projectId && <PublishModal projectId={projectId} entry={dialog.entry} onClose={() => setDialog(null)} onDone={load} />}
      {dialog?.kind === "copy" && projectId && entries && <CopyModal projectId={projectId} entry={dialog.entry} all={entries} onClose={() => setDialog(null)} onDone={load} />}
      {dialog?.kind === "versions" && <VersionsModal projectId={projectId} entry={dialog.entry} admin={admin} onClose={() => setDialog(null)} onDone={load} />}
    </>
  );
}
