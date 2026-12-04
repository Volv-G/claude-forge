import { WorkerIcon } from "../Icon";
import { useEffect, useState } from "react";
import { useAction } from "../../state/useAction";
import { api } from "../../api/client";
import { InstanceLabels, LabelChip } from "../Labels";
import { workerHasMemory, workerLastUsed } from "../../api/types";
import { fmtRelative, fmtTime } from "../../util/format";
import { activeFilter, agentHref, allInstanceLabels, filterWorkers, instanceLabels, workerInstanceKeys, workerStatusLine, workersSummary } from "../../util/agents";
import { Modal } from "../ui/Modal";
import { RowMenu } from "../ui/RowMenu";
import { rowLink } from "../ui/rowLink";
import { overrideLines, suggestWorkerName, typeBadge } from "../../util/workerTypes";
import { inheritedChoice, modelLabel, sourceText } from "../../util/models";
import { ModelDialog } from "../ui/ModelDialog";
import type { ProjectModels, Worker, WorkerType, WorktreeInfo } from "../../api/types";

/** The worker's model and effort; for users who manage Prime a button that opens the picker. The tooltip says where it comes from. */
function ModelChip({ w, canManage, onPick }: { w: Worker; canManage: boolean; onPick: () => void }) {
  const r = w.resolved;
  const text = modelLabel(r?.model ?? w.model, r?.effort ?? w.effort);
  const src = sourceText(r?.model_source, w.type);
  const dropped = r?.effort_dropped ? ` Effort ${w.effort ?? ""} is dropped: not supported by ${r.model}.` : "";
  const title = `${src}.${dropped}${canManage ? " Click to change." : ""}`;
  return canManage ? (
    <button className="link small" title={title} aria-label={`Model of ${w.name}: ${text}`} onClick={onPick}>
      {text}
    </button>
  ) : (
    <span className="muted small" title={title}>
      {text}
    </span>
  );
}

/** The project's workers: label filter, one row per worker and the add-worker dialog. */
export function WorkersSection({
  projectId,
  workers: allWorkers,
  worktrees: worktreesAll,
  models,
  canManage,
  onChanged,
}: {
  projectId: string;
  workers: Worker[];
  models?: ProjectModels;
  worktrees: WorktreeInfo[];
  canManage: boolean;
  onChanged: () => void;
}) {
  const [types, setTypes] = useState<WorkerType[]>([]);
  const [addingWorker, setAddingWorker] = useState(false);
  useEffect(() => {
    let cancelled = false;
    api.workerTypes().then((t) => !cancelled && setTypes(t), () => undefined);
    return () => {
      cancelled = true;
    };
  }, []);
  const [labelFilter, setLabelFilter] = useState<string | null>(null);
  const allLabels = allInstanceLabels(allWorkers);
  const filter = activeFilter(allLabels, labelFilter);
  const workers = filterWorkers(allWorkers, filter);
  const countInstances = (ws: Worker[]) => ws.reduce((n, w) => n + workerInstanceKeys(w, worktreesAll).length, 0);
  const totalInstances = countInstances(allWorkers);
  const toggleFilter = (l: string) => setLabelFilter(filter?.toLowerCase() === l.toLowerCase() ? null : l);

  return (
    <>
        <div className="pdetail-section">
          <div className="pdetail-h">
            Workers <span className="muted">{filter ? `${countInstances(workers)} of ${totalInstances}` : totalInstances}</span>
            {canManage && types.length > 0 && (
              <>
                <div className="spacer" />
                <button className="link small" onClick={() => setAddingWorker(true)}>
                  + add
                </button>
              </>
            )}
          </div>
          {allWorkers.length > 6 && allLabels.length > 0 && (
            <div className="label-filter">
              {allLabels.map((l) => (
                <LabelChip key={l} label={l} onClick={() => toggleFilter(l)} active={filter?.toLowerCase() === l.toLowerCase()} />
              ))}
            </div>
          )}
          {allWorkers.length === 0 && <div className="muted small">None yet. Built-in pipelines create the workers they need; or add one.</div>}
          {workers.map((w) => (
            <WorkerRow key={w.name} projectId={projectId} types={types} models={models} worktrees={worktreesAll.filter((t) => t.worker === w.name)} w={w} canManage={canManage} onChanged={onChanged} onFilter={allWorkers.length > 6 ? toggleFilter : undefined} activeLabel={filter} />
          ))}
        </div>
        {addingWorker && <AddWorkerModal projectId={projectId} types={types} existing={allWorkers.map((w) => w.name)} onClose={() => setAddingWorker(false)} onAdded={onChanged} />}
    </>
  );
}

function WorkerRow({
  projectId,
  w,
  canManage,
  onChanged,
  onFilter,
  activeLabel,
  worktrees,
  types,
  models,
}: {
  projectId: string;
  worktrees: WorktreeInfo[];
  types: WorkerType[];
  models?: ProjectModels;
  w: Worker;
  canManage: boolean;
  onChanged: () => void;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
}) {
  const [err, setErr] = useState<string | null>(null);
  const { run } = useAction(setErr);
  // Which worker's labels are being edited: "" = main workspace, a worktree id, or null.
  const [editing, setEditing] = useState<string | null>(null);
  const [showRole, setShowRole] = useState(false);
  const [pickingModel, setPickingModel] = useState(false);
  // What the worker actually runs with: the type's role + project rules + its extras.
  const role = w.resolved?.role ?? w.role;
  const badge = typeBadge(w, types);
  const overrides = overrideLines(w, types);
  const hasMemory = workerHasMemory(w);
  const lastUsed = workerLastUsed(w);
  const live = workerStatusLine(w);
  const mainLabels = instanceLabels(w, "");
  const keys = workerInstanceKeys(w, worktrees);
  const known = new Set(worktrees.map((t) => t.id));
  // Workers with a session whose worktree is gone: still a worker, shown as a plain row.
  const orphans = keys.filter((k) => k !== "" && !known.has(k));
  const saveLabels = (worktree: string) => async (labels: string[]) => {
    await api.setInstanceLabels(projectId, w.name, labels, worktree || undefined);
    setEditing(null);
    onChanged();
  };
  const newWorktree = async () => {
    const name = prompt(
      `New worktree for ${w.name}: name (lowercase letters, digits, - _).\nIt is created from the branch checked out in the project workspace, as branch ${w.name}/<name>.`,
    )?.trim();
    if (!name) return;
    await run(() => api.createWorktree(projectId, { worker: w.name, name }), { after: onChanged });
  };
  const act = (fn: () => Promise<unknown>, confirmText: string) => run(fn, { confirmText, after: onChanged });
  return (
    <div className="worker-row">
      <div className="worker-top">
        <div className="worker-head">
          <WorkerIcon name={w.name} type={w.type} size={24} />
          <span className={`worker-dot ${w.busy || live ? "busy" : hasMemory ? "mem" : "fresh"}`} />
          <a className="strong mono worker-name worker-link" href={agentHref(projectId, w.name)} title={`${role ? `${w.name}\n\n${role}\n\n` : ""}Open: what ${w.name} is doing and has done`}>
            {w.name}
            <span className="link-chev" aria-hidden="true"> ›</span>
          </a>
          <span className="muted small" title="Workers of this role: the main workspace and each worktree">
            {workersSummary(w, keys)}
          </span>
          {badge && (
            <span className={`tag ${badge.unknown ? "tag-warn" : ""}`} title={w.type ? (badge.unknown ? `Type \`${w.type}\` is not known to this Forge: the worker runs with its own role only` : `Linked to the built-in worker type \`${w.type}\`: role, model, permissions and tools come from it unless overridden`) : undefined}>
              {badge.text}
            </span>
          )}
          {(w.resolved?.model ?? w.model ?? w.resolved?.effort ?? canManage) && (
            <ModelChip
              w={w}
              canManage={canManage}
              onPick={() => setPickingModel(true)}
            />
          )}
          <span className={`tag ${hasMemory ? "tag-mem" : ""}`} title={live?.tooltip ?? (hasMemory ? "has a session in at least one place (see below)" : "no session yet")}>
            {live?.short ?? (w.busy ? "working" : hasMemory ? "has memory" : "fresh")}
          </span>
        </div>
        {(canManage || role) && (
          <RowMenu
            label={`Actions for ${w.name}`}
            items={[
              ...(role ? [{ key: "role", text: showRole ? "hide role" : "show role", onSelect: () => setShowRole((v) => !v) }] : []),
              ...(canManage
                ? [
                    ...(mainLabels.length === 0 && editing !== "" ? [{ key: "labels", text: "label main workspace", onSelect: () => setEditing("") }] : []),
                    { key: "wt", text: "new worktree", onSelect: () => void newWorktree() },
                    ...(hasMemory
                      ? [
                          {
                            key: "reset",
                            text: "reset all memory",
                            disabled: w.busy,
                            onSelect: () => void act(() => api.resetWorker(projectId, w.name), `Reset ${w.name}'s memory everywhere (main workspace and worktrees)? Its next task starts a fresh session.`),
                          },
                        ]
                      : []),
                    { key: "del", text: "delete", danger: true, disabled: w.busy, onSelect: () => void act(() => api.deleteWorker(projectId, w.name), `Delete worker ${w.name}?`) },
                  ]
                : []),
            ]}
          />
        )}
      </div>
      {role && showRole && <div className="worker-role muted small">{role}</div>}
      {pickingModel && (
        <ModelDialog
          title={`Model of worker ${w.name}`}
          model={w.model}
          effort={w.effort}
          allowAuto
          inherit={(() => {
            const i = inheritedChoice(w.type, models, types);
            return `${modelLabel(i.model, i.effort)} from ${i.from}`;
          })()}
          onSave={async (model, effort) => {
            await api.setWorkerModel(projectId, w.name, { model, effort });
            onChanged();
          }}
          onClose={() => setPickingModel(false)}
        />
      )}
      {overrides.length > 0 && (
        <div className="muted tiny" title="Project-level overrides of the built-in type">
          overrides: {overrides.join(" · ")}
        </div>
      )}
      <div className="muted tiny">
        {(w.resolved?.permission_mode ?? w.permission_mode) && <span>{w.resolved?.permission_mode ?? w.permission_mode} · </span>}
        {(w.resolved?.allowed_tools ?? w.allowed_tools).length > 0 && <span>{(w.resolved?.allowed_tools ?? w.allowed_tools).join(", ")} · </span>}
        <span title={lastUsed ? fmtTime(lastUsed) : undefined}>last used {lastUsed ? fmtRelative(lastUsed) : "never"}</span>
      </div>
      <WorkerMemory projectId={projectId} w={w} canManage={canManage} onChanged={onChanged} />
      {(
        <>
          <div className="worktree-row small instance-link" {...rowLink(agentHref(projectId, w.name, ""), `${w.name}: main workspace activity`)} title="Open the activity of this worker">
            <span className="mono" title="The role's worker in the project workspace">
              ⌂ main workspace
            </span>
            {w.instances?.[""]?.busy && <span className="st-running">◐ working</span>}
            <div className="spacer" />
            {canManage && editing !== "" && (
              <button className="link small" onClick={() => setEditing("")} title="Edit the labels of this worker">
                edit labels
              </button>
            )}
            <span className="link-chev" aria-hidden="true">›</span>
          </div>
          <InstanceLabels labels={mainLabels} editing={editing === ""} onFilter={onFilter} activeLabel={activeLabel} onSave={saveLabels("")} onCancel={() => setEditing(null)} />
        </>
      )}
      {orphans.map((k) => (
        <div key={k} className="worktree-row small instance-link" {...rowLink(agentHref(projectId, w.name, k), `${w.name}: ${k} activity`)} title="Open the activity of this worker">
          <span className="mono">⎇ {k.split("/").slice(1).join("/") || k}</span>
          <span className="muted tiny">worktree gone</span>
          {w.instances?.[k]?.busy && <span className="st-running">◐ working</span>}
          <div className="spacer" />
          <span className="link-chev" aria-hidden="true">›</span>
        </div>
      ))}
      {worktrees.map((t) => (
        <WorktreeRow
          key={t.id}
          workerName={w.name}
          projectId={projectId}
          t={t}
          labels={instanceLabels(w, t.id)}
          labelEdit={{ editing: editing === t.id, onEdit: () => setEditing(t.id), onSave: saveLabels(t.id), onCancel: () => setEditing(null) }}
          onFilter={onFilter}
          activeLabel={activeLabel}
          canManage={canManage}
          onChanged={onChanged}
          onError={setErr}
        />
      ))}
      {err && <div className="err-line small">{err}</div>}
    </div>
  );
}

/** One memory per place the worker has worked: main workspace and each worktree. */
function WorkerMemory({ projectId, w, canManage, onChanged }: { projectId: string; w: Worker; canManage: boolean; onChanged: () => void }) {
  const [err, setErr] = useState<string | null>(null);
  const { run } = useAction(setErr);
  const entries = Object.entries(w.instances ?? {}).filter(([, i]) => i.session_id);
  if (entries.length === 0) return null;
  const reset = async (key: string) => {
    const where = key === "" ? "the main workspace" : `worktree ${key}`;
    await run(() => api.resetWorker(projectId, w.name, key === "" ? "main" : key), {
      confirmText: `Reset ${w.name}'s memory in ${where}? Its next task there starts a fresh session.`,
      after: onChanged,
    });
  };
  return (
    <div className="muted tiny worker-memory">
      memory:{" "}
      {entries.map(([key, i]) => (
        <span key={key} className="mem-chip" title={`session ${i.session_id}${i.cwd ? ` in ${i.cwd}` : ""}`}>
          {i.busy ? "◐ " : ""}
          {key === "" ? "main" : key.split("/").slice(1).join("/")}
          {canManage && (
            <button className="link tiny" disabled={i.busy} onClick={() => void reset(key)} title="Forget this memory">
              reset
            </button>
          )}
        </span>
      ))}
      {err && <span className="err-line small"> {err}</span>}
    </div>
  );
}

/** A worktree of a worker: status plus merge / abandon (both delete things, so they say what). */
function WorktreeRow({
  projectId,
  workerName,
  t,
  labels,
  labelEdit,
  onFilter,
  activeLabel,
  canManage,
  onChanged,
  onError,
}: {
  projectId: string;
  workerName: string;
  t: WorktreeInfo;
  labels: string[];
  labelEdit: LabelEdit;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
  canManage: boolean;
  onChanged: () => void;
  onError: (m: string | null) => void;
}) {
  const { editing, onEdit, onSave, onCancel } = labelEdit;
  const { working, run: act } = useAction(onError);
  const running = t.active_runs.length > 0;
  const run = (fn: () => Promise<unknown>) => act(fn, { after: onChanged });
  const merge = () => {
    if (
      !confirm(
        `Merge worktree ${t.id}?\n\nIts branch ${t.branch} is rebased onto ${t.base} and ${t.base} is fast-forwarded (${t.ahead ?? "?"} commit(s)).\n\nAfterwards this DELETES:\n • the worktree folder ${t.path}\n • the branch ${t.branch} (it is merged)\n • the worker memories (sessions) in this worktree\n\nIf there are conflicts nothing is changed.`,
      )
    )
      return;
    void run(() => api.mergeWorktree(projectId, t.id));
  };
  const abandon = () => {
    const lost = t.ahead ?? 0;
    const dirty = t.dirty ?? 0;
    if (
      !confirm(
        `Abandon worktree ${t.id}?\n\nThis DELETES:\n • the worktree folder ${t.path}\n • the branch ${t.branch}${lost > 0 ? ` — ${lost} commit(s) not in ${t.base} will be LOST` : ""}\n${dirty > 0 ? ` • ${dirty} file(s) with uncommitted changes — LOST\n` : ""} • the worker memories (sessions) in this worktree\n\nUse merge instead to keep the work.`,
      )
    )
      return;
    void run(() => api.removeWorktree(projectId, t.id, lost > 0 || dirty > 0));
  };
  return (
    <>
    <div className="worktree-row small instance-link" {...rowLink(agentHref(projectId, workerName, t.id), `${workerName}: worktree ${t.name} activity`)}>
      <span className="mono" title={t.path}>
        ⎇ {t.name}
      </span>
      <span className="muted tiny mono" title={`branch ${t.branch} from ${t.base}`}>
        {t.branch} ← {t.base}
      </span>
      {!t.exists ? (
        <span className="tag tag-warn">folder missing</span>
      ) : (
        <>
          <span className="tag" title="commits ahead of / behind the base branch">
            ↑{t.ahead ?? "?"} ↓{t.behind ?? "?"}
          </span>
          {(t.dirty ?? 0) > 0 && (
            <span className="tag tag-warn" title="files with uncommitted changes">
              {t.dirty} dirty
            </span>
          )}
        </>
      )}
      {running && <span className="st-running" title={t.active_runs.join(", ")}>◐ {t.active_runs.length} running</span>}
      <div className="spacer" />
      {canManage && (
        <>
          {!editing && (
            <button className="link small" onClick={onEdit} title="Edit the labels of this worker (what it is dedicated to)">
              edit labels
            </button>
          )}
          <button className="link small" disabled={working || running || !t.exists || (t.ahead ?? 0) === 0} onClick={merge} title="Rebase onto the base, fast-forward it, then remove the worktree and branch">
            merge
          </button>
          <button className="link small danger-link" disabled={working || running} onClick={abandon} title="Delete the worktree folder, branch and worker memories there">
            abandon
          </button>
        </>
      )}
      <span className="link-chev" aria-hidden="true">›</span>
    </div>
    <InstanceLabels labels={labels} editing={editing} onFilter={onFilter} activeLabel={activeLabel} onSave={onSave} onCancel={onCancel} />
    </>
  );
}

/** The label editor of one worker: whether it is open and what its buttons do. */
interface LabelEdit {
  editing: boolean;
  onEdit: () => void;
  onSave: (labels: string[]) => Promise<void>;
  onCancel: () => void;
}

/** Pick a built-in worker type, name the worker and optionally add extra instructions. */
function AddWorkerModal({ projectId, types, existing, onClose, onAdded }: { projectId: string; types: WorkerType[]; existing: string[]; onClose: () => void; onAdded: () => void }) {
  const [typeId, setTypeId] = useState(types[0]?.id ?? "");
  const [name, setName] = useState(() => suggestWorkerName(types[0]?.id ?? "worker", existing));
  const [role, setRole] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const pick = (id: string) => {
    setTypeId(id);
    setName(suggestWorkerName(id, existing));
  };
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      await api.addWorker(projectId, { name: name.trim(), type: typeId, role: role.trim() || undefined });
      onAdded();
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title="Add worker" onClose={onClose}>
      <div className="muted small">A worker linked to a built-in type: its role, model and tools come from the type.</div>
      <div className="worker-types" role="radiogroup" aria-label="Worker type">
        {types.map((t) => (
          <label key={t.id} className={`worker-type ${t.id === typeId ? "sel" : ""}`}>
            <input type="radio" name="worker-type" checked={t.id === typeId} onChange={() => pick(t.id)} />
            <span className="strong">{t.display_name}</span> <span className="small">{t.summary}</span>
            <div className="muted tiny">
              {[t.model, t.permission_mode, t.allowed_tools.length ? t.allowed_tools.join(", ") : null].filter(Boolean).join(" · ")}
            </div>
          </label>
        ))}
      </div>
      <label className="small">
        name
        <input aria-label="Worker name" value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <label className="small">
        extra instructions (optional)
        <textarea aria-label="Extra instructions" rows={3} value={role} onChange={(e) => setRole(e.target.value)} placeholder="e.g. Your area: ui/" />
      </label>
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy || !name.trim() || !typeId} onClick={() => void submit()}>
          Add
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}
