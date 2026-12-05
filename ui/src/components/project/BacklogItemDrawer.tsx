import { useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { BacklogItem, BacklogItemInput, BacklogItemPatch, ProjectDetail, RunSummary } from "../../api/types";
import { activeText, attemptRuns, itemProblem, runStatusText, runTone } from "../../util/backlog";
import { fmtCost, fmtRelative } from "../../util/format";
import { runHref } from "../../util/routes";
import { EMPTY, formOf, inputOf, patchOf, type ItemForm, type Kind, type PlaceKind } from "../../util/backlogForm";


/**
 * The side drawer that adds an item or edits one: the work (a pipeline with arguments, or a role and what it should do),
 * the place, the dependencies and the policies. Work and place are fixed while the item runs.
 */
export function BacklogItemDrawer({
  projectId,
  item,
  otherIds,
  runs = {},
  onClose,
  onAdd,
  onSave,
}: {
  projectId: string;
  /** The item to edit; none: a new one. */
  item: BacklogItem | null;
  otherIds: string[];
  /** The live summaries of the inner runs, by id. */
  runs?: Record<string, RunSummary>;
  onClose: () => void;
  onAdd: (input: BacklogItemInput) => Promise<void>;
  onSave: (id: string, patch: BacklogItemPatch) => Promise<void>;
}) {
  const old = useMemo(() => (item ? formOf(item) : EMPTY), [item]);
  const [f, setF] = useState<ItemForm>(old);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  useEffect(() => {
    api.project(projectId).then(setDetail).catch(() => setDetail(null));
  }, [projectId]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  const set = (patch: Partial<ItemForm>) => setF((cur) => ({ ...cur, ...patch }));
  const running = item?.status === "running" || item?.status === "merging";
  const attempts = item ? attemptRuns(item) : [];
  const roles = Object.keys(detail?.project.workers ?? {});
  const submit = async () => {
    setErr(null);
    const problem = itemProblem(f);
    if (problem) return setErr(problem);
    setBusy(true);
    try {
      if (item) await onSave(item.id, patchOf(f, old, item));
      else await onAdd(inputOf(f));
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <aside className="bl-drawer" role="dialog" aria-label={item ? `Edit ${item.title}` : "Add item"}>
      <div className="bl-drawer-head">
        <span className="strong">{item ? `Edit #${item.id}` : "Add item"}</span>
        <div className="spacer" />
        {attempts[0]?.latest && (
          <a className="btn small" href={runHref(attempts[0].run_id)} title="Open the run of the latest attempt">
            Open run
          </a>
        )}
        <button className="btn ghost small" onClick={onClose} aria-label="Close">
          ✕
        </button>
      </div>
      <div className="bl-drawer-body">
        {attempts.length > 0 && (
          <>
            <label className="small muted">Runs</label>
            <ul className="bl-attempts" aria-label="Runs of this item">
              {attempts.map((a) => {
                const live = runs[a.run_id];
                const at = activeText(live);
                return (
                  <li key={a.n}>
                    <a href={runHref(a.run_id)} title={`Run ${a.run_id}`}>
                      attempt {a.n}
                    </a>
                    <span className={`pill ${runTone(live?.status ?? (a.status as RunSummary["status"]))}`}>{live ? runStatusText(live) : a.status}</span>
                    {at && <span className="tag">at {at}</span>}
                    {a.latest && <span className="muted tiny">latest</span>}
                    <span className="muted tiny">{fmtRelative(a.started_at)}</span>
                    {(live?.cost_usd ?? a.cost_usd) > 0 && <span className="muted tiny">{fmtCost(live?.cost_usd ?? a.cost_usd)}</span>}
                  </li>
                );
              })}
            </ul>
          </>
        )}
        <label className="small muted">Title</label>
        <input autoFocus aria-label="Item title" value={f.title} maxLength={200} onChange={(e) => set({ title: e.target.value })} />
        {!item && (
          <>
            <label className="small muted">Id (optional; made from the title)</label>
            <input aria-label="Item id" value={f.id} maxLength={64} placeholder="auth-api" onChange={(e) => set({ id: e.target.value })} />
          </>
        )}

        <label className="small muted">Work</label>
        {running && <div className="muted tiny">Work and place can't change while the item runs; cancel it first.</div>}
        <select aria-label="Kind of work" value={f.kind} disabled={running} onChange={(e) => set({ kind: e.target.value as Kind })}>
          <option value="pipeline">A pipeline</option>
          <option value="role">One turn of a role's worker</option>
        </select>
        {f.kind === "pipeline" ? (
          <>
            <input aria-label="Pipeline" list="bl-pipelines" value={f.pipeline} disabled={running} placeholder="dev-loop" onChange={(e) => set({ pipeline: e.target.value })} />
            <datalist id="bl-pipelines">{detail?.pipelines.map((p) => <option key={p.name} value={p.name} />)}</datalist>
            <label className="small muted">Arguments (JSON; values may use {"{{ items.<id>.outputs.<name> }}"})</label>
            <textarea aria-label="Pipeline arguments" rows={4} value={f.args} disabled={running} placeholder={'{"task": "Implement …"}'} onChange={(e) => set({ args: e.target.value })} />
          </>
        ) : (
          <>
            <input aria-label="Role" list="bl-roles" value={f.role} disabled={running} placeholder="coder" onChange={(e) => set({ role: e.target.value })} />
            <datalist id="bl-roles">{roles.map((r) => <option key={r} value={r} />)}</datalist>
            <textarea aria-label="Prompt" rows={5} value={f.prompt} disabled={running} placeholder="What the worker should do, and how to tell it is done" onChange={(e) => set({ prompt: e.target.value })} />
          </>
        )}

        <label className="small muted">Place</label>
        <select aria-label="Place" value={f.place} disabled={running} onChange={(e) => set({ place: e.target.value as PlaceKind })}>
          <option value="main">The main workspace</option>
          <option value="new_worktree">A new worktree of its own</option>
          <option value="worktree">An existing worktree</option>
        </select>
        {f.place === "new_worktree" && (
          <div className="bl-two">
            <input aria-label="Role that owns the worktree" list="bl-roles" value={f.placeRole} disabled={running} placeholder="role" onChange={(e) => set({ placeRole: e.target.value })} />
            <input aria-label="Worktree name" value={f.placeName} disabled={running} placeholder="name (default: <backlog>-<item>)" onChange={(e) => set({ placeName: e.target.value })} />
          </div>
        )}
        {f.place === "worktree" && <input aria-label="Worktree id" list="bl-worktrees" value={f.worktree} disabled={running} placeholder="coder/feature" onChange={(e) => set({ worktree: e.target.value })} />}
        <datalist id="bl-worktrees">{detail?.worktrees?.map((w) => <option key={w.id} value={w.id} />)}</datalist>

        <label className="small muted">Depends on (item ids, comma separated)</label>
        <input aria-label="Dependencies" list="bl-items" value={f.deps} placeholder="design, api" onChange={(e) => set({ deps: e.target.value })} />
        <datalist id="bl-items">{otherIds.map((i) => <option key={i} value={i} />)}</datalist>

        <div className="bl-two">
          <div>
            <label className="small muted">Lane</label>
            <input aria-label="Lane" value={f.lane} placeholder="backend" onChange={(e) => set({ lane: e.target.value })} />
          </div>
          <div>
            <label className="small muted">Priority (lower first)</label>
            <input aria-label="Priority" type="number" value={f.priority} onChange={(e) => set({ priority: e.target.value })} />
          </div>
        </div>
        <div className="bl-two">
          <div>
            <label className="small muted">If it fails</label>
            <select aria-label="On failure" value={f.onFailure} onChange={(e) => set({ onFailure: e.target.value })}>
              <option value="">Backlog default</option>
              <option value="ask">Ask me</option>
              <option value="skip">Carry on</option>
              <option value="stop">Pause the backlog</option>
              <option value="retry 2">Retry twice, then ask</option>
            </select>
          </div>
          <div>
            <label className="small muted">Worktree when done</label>
            <select aria-label="Merge policy" value={f.merge} onChange={(e) => set({ merge: e.target.value })}>
              <option value="">Backlog default</option>
              <option value="ask">Ask me</option>
              <option value="on_success">Merge at once</option>
              <option value="never">Leave it</option>
            </select>
          </div>
        </div>
        <div className="bl-two">
          <div>
            <label className="small muted">Counts as done when</label>
            <input aria-label="Success condition" value={f.successWhen} placeholder="outputs.done" onChange={(e) => set({ successWhen: e.target.value })} />
          </div>
          <div>
            <label className="small muted">Attempts</label>
            <input aria-label="Attempts" type="number" min={1} value={f.maxAttempts} onChange={(e) => set({ maxAttempts: e.target.value })} />
          </div>
        </div>
        {err && <div className="callout error small">{err}</div>}
        <div className="pv-row">
          <button className="btn primary small" disabled={busy} onClick={() => void submit()}>
            {item ? "Save" : "Add item"}
          </button>
          <button className="btn small" onClick={onClose}>
            Cancel
          </button>
        </div>
      </div>
    </aside>
  );
}
