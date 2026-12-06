import { useState } from "react";
import { api } from "../../api/client";
import type { BacklogSummary } from "../../api/types";
import { usePolling } from "../../state/usePolling";
import { backlogHref, backlogOrder, progressOf, progressText, stateLabel, stateTone } from "../../util/backlog";
import { fmtCost } from "../../util/format";
import { navigate } from "../../util/nav";
import { Modal } from "../ui/Modal";
import "./backlog.css";

/** The segments of a backlog's progress bar: done, running, waiting for you, ended badly; the rest is queued. */
export function ProgressBar({ counts }: { counts: Record<string, number> }) {
  const p = progressOf(counts);
  const pct = (n: number) => (p.total === 0 ? 0 : (n / p.total) * 100);
  return (
    <div className="bl-bar" role="img" aria-label={progressText(p)} title={progressText(p)}>
      <span className="bl-seg st-succeeded" style={{ width: `${pct(p.done)}%` }} />
      <span className="bl-seg st-running" style={{ width: `${pct(p.running)}%` }} />
      <span className="bl-seg st-paused" style={{ width: `${pct(p.waiting)}%` }} />
      <span className="bl-seg st-failed" style={{ width: `${pct(p.ended)}%` }} />
    </div>
  );
}

/** Make a backlog: a title and the brief every item gets. */
export function NewBacklogModal({ onClose, onCreate }: { onClose: () => void; onCreate: (v: { title: string; brief: string }) => Promise<void> }) {
  const [title, setTitle] = useState("");
  const [brief, setBrief] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    try {
      await onCreate({ title: title.trim(), brief: brief.trim() });
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title="New backlog" onClose={onClose}>
      <div className="muted small">A list of work items Forge runs for you, in order, in parallel where it may, across restarts. Prime can fill it too.</div>
      <label className="small muted">Title</label>
      <input autoFocus aria-label="Backlog title" value={title} maxLength={120} onChange={(e) => setTitle(e.target.value)} />
      <label className="small muted">Brief: the shared context of all items (goal, constraints; no secrets)</label>
      <textarea aria-label="Backlog brief" value={brief} maxLength={4096} rows={5} onChange={(e) => setBrief(e.target.value)} />
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy || !title.trim()} onClick={() => void submit()}>
          Create
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/** Project panel section: the project's backlogs, one row each (docs/design/backlog.md). */
export function BacklogsSection({ projectId, canManage }: { projectId: string; canManage: boolean }) {
  const [rows, setRows] = useState<BacklogSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const reload = usePolling(() => api.backlogs(projectId), { onData: (r) => (setRows(backlogOrder(r)), setError(null)), onError: (e) => setError(e.message), intervalMs: 8000, onReset: () => setRows(null) }, [projectId]);
  // Nothing to show and nothing to do: no section.
  if (rows !== null && rows.length === 0 && !canManage) return null;
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        ☰ Backlogs <span className="muted">{rows?.length ?? 0}</span>
        <div className="spacer" />
        {canManage && (
          <button className="link small" onClick={() => setCreating(true)}>
            + backlog
          </button>
        )}
      </div>
      {error && <div className="callout error small">{error}</div>}
      {rows?.length === 0 && <div className="muted small">No backlogs. Use one for work of several tasks: Forge starts each item when it may and carries results forward.</div>}
      {rows?.map((b) => (
        <a key={b.id} className="bl-row" href={backlogHref(projectId, b.id)}>
          <div className="bl-row-top">
            <span className="strong bl-row-title">{b.title}</span>
            <span className={`pill ${stateTone(b.state)}`}>{stateLabel(b.state)}</span>
          </div>
          <div className="bl-row-sub">
            <ProgressBar counts={b.counts} />
            <span className="muted tiny">{progressText(progressOf(b.counts))}</span>
            <span className="muted tiny">{fmtCost(b.cost_usd)}</span>
          </div>
        </a>
      ))}
      {creating && (
        <NewBacklogModal
          onClose={() => setCreating(false)}
          onCreate={async (v) => {
            const b = await api.createBacklog(projectId, { title: v.title, brief: v.brief || undefined });
            await reload();
            navigate(backlogHref(projectId, b.id));
          }}
        />
      )}
    </div>
  );
}
