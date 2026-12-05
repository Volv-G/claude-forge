import { WorkerIcon } from "../Icon";
import { useEffect, useState } from "react";
import { useAction } from "../../state/useAction";
import { api } from "../../api/client";
import { InstanceLabels, LabelChip } from "../Labels";
import { workerHasMemory, workerLastUsed } from "../../api/types";
import { fmtRelative, fmtTime } from "../../util/format";
import { activeFilter, agentHref, allInstanceLabels, filterWorkers, instanceLabels, rolesSummary, workerLabel, workerPlaces, workerStatusLine, workersSummary, type WorkerPlace } from "../../util/agents";
import { Modal } from "../ui/Modal";
import { RowMenu } from "../ui/RowMenu";
import { rowLink } from "../ui/rowLink";
import { overrideLines, suggestWorkerName, typeBadge } from "../../util/workerTypes";
import { inheritedChoice, modelLabel, sourceText } from "../../util/models";
import { ModelDialog } from "../ui/ModelDialog";
import type { ProjectModels, Worker, WorkerType, WorktreeInfo } from "../../api/types";

/** The role's model and effort; for users who manage Prime a button that opens the picker. The tooltip says where it comes from. */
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

/**
 * The project's roles and their workers: one card per role (type badge, name, model, definition) with one row per worker
 * inside it (its place, busy state, memory and labels), plus the label filter and the add-role dialog.
 */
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
  const [adding, setAdding] = useState(false);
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
  const roles = filterWorkers(allWorkers, filter);
  const countWorkers = (ws: Worker[]) => ws.reduce((n, w) => n + workerPlaces(w, worktreesAll).length, 0);
  const toggleFilter = (l: string) => setLabelFilter(filter?.toLowerCase() === l.toLowerCase() ? null : l);

  return (
    <>
      <div className="pdetail-section">
        <div className="pdetail-h">
          Roles{" "}
          <span className="muted" title="A role is a named agent definition; it has one worker per place it works in (the main workspace and each worktree), each with its own memory and labels">
            {filter ? `${roles.length} of ${allWorkers.length} with “${filter}”` : rolesSummary(allWorkers.length, countWorkers(allWorkers))}
          </span>
          {canManage && types.length > 0 && (
            <>
              <div className="spacer" />
              <button className="link small" onClick={() => setAdding(true)}>
                + add role
              </button>
            </>
          )}
        </div>
        {allWorkers.length > 6 && allLabels.length > 0 && (
          <div className="label-filter" title="Labels of workers: show only the roles with a worker carrying it">
            {allLabels.map((l) => (
              <LabelChip key={l} label={l} onClick={() => toggleFilter(l)} active={filter?.toLowerCase() === l.toLowerCase()} />
            ))}
          </div>
        )}
        {allWorkers.length === 0 && <div className="muted small">No roles yet. Built-in pipelines create the roles they need; or add one.</div>}
        {roles.map((w) => (
          <RoleCard key={w.name} projectId={projectId} types={types} models={models} worktrees={worktreesAll} w={w} canManage={canManage} onChanged={onChanged} onFilter={allWorkers.length > 6 ? toggleFilter : undefined} activeLabel={filter} />
        ))}
      </div>
      {adding && <AddRoleModal projectId={projectId} types={types} existing={allWorkers.map((w) => w.name)} onClose={() => setAdding(false)} onAdded={onChanged} />}
    </>
  );
}

/** One role: its type badge, name, model and definition, then one row per worker. */
function RoleCard({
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
  /** All of the project's worktrees (the role's workers may work in worktrees of other roles too). */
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
  // What the role's workers actually run with: the type's role + project rules + its extras.
  const role = w.resolved?.role ?? w.role;
  const badge = typeBadge(w, types);
  const overrides = overrideLines(w, types);
  const hasMemory = workerHasMemory(w);
  const lastUsed = workerLastUsed(w);
  const live = workerStatusLine(w);
  const places = workerPlaces(w, worktrees);
  const saveLabels = (worktree: string) => async (labels: string[]) => {
    await api.setInstanceLabels(projectId, w.name, labels, worktree || undefined);
    setEditing(null);
    onChanged();
  };
  const newWorktree = async () => {
    const name = prompt(
      `New worktree for role ${w.name} (it gets its own worker there): name (lowercase letters, digits, - _).\nIt is created from the branch checked out in the project workspace, as branch ${w.name}/<name>.`,
    )?.trim();
    if (!name) return;
    await run(() => api.createWorktree(projectId, { worker: w.name, name }), { after: onChanged });
  };
  const act = (fn: () => Promise<unknown>, confirmText: string) => run(fn, { confirmText, after: onChanged });
  const badgeTitle = badge.custom
    ? "Custom role: not linked to a built-in type, it runs with its own instructions only"
    : badge.unknown
      ? `Type \`${w.type}\` is not known to this Forge: the role runs with its own instructions only`
      : `Linked to the built-in type \`${w.type}\`: instructions, model, permissions and tools come from it unless overridden`;
  return (
    <div className="worker-row role-card">
      <div className="worker-top">
        <div className="worker-head">
          <span className={`tag role-type ${badge.unknown ? "tag-warn" : ""}`} title={badgeTitle}>
            {badge.text}
          </span>
          <span className="muted tiny" aria-hidden="true">→</span>
          <WorkerIcon name={w.name} type={w.type} size={24} />
          <a className="strong mono worker-name worker-link" href={agentHref(projectId, w.name)} title={`Role ${w.name}${role ? `\n\n${role}` : ""}\n\nOpen: what its workers are doing and have done`}>
            {w.name}
            <span className="link-chev" aria-hidden="true"> ›</span>
          </a>
          <span className="muted tiny">role</span>
          {(w.resolved?.model ?? w.model ?? w.resolved?.effort ?? canManage) && <ModelChip w={w} canManage={canManage} onPick={() => setPickingModel(true)} />}
          <span className={`muted small ${live ? "st-running" : ""}`} title={live?.tooltip ?? "One worker per place the role works in: the main workspace and each worktree"}>
            {workersSummary(w, places.map((p) => p.key))}
          </span>
        </div>
        {(canManage || role) && (
          <RowMenu
            label={`Actions for role ${w.name}`}
            items={[
              ...(role ? [{ key: "role", text: showRole ? "hide instructions" : "show instructions", onSelect: () => setShowRole((v) => !v) }] : []),
              ...(canManage
                ? [
                    { key: "wt", text: "new worktree (new worker)", onSelect: () => void newWorktree() },
                    ...(hasMemory
                      ? [
                          {
                            key: "reset",
                            text: "reset memory of all workers",
                            disabled: w.busy,
                            onSelect: () => void act(() => api.resetWorker(projectId, w.name), `Reset the memory of all of ${w.name}'s workers (main workspace and worktrees)? Their next tasks start fresh sessions.`),
                          },
                        ]
                      : []),
                    { key: "del", text: "delete role", danger: true, disabled: w.busy, onSelect: () => void act(() => api.deleteWorker(projectId, w.name), `Delete role ${w.name} and the memory of all its workers?`) },
                  ]
                : []),
            ]}
          />
        )}
      </div>
      {role && showRole && <div className="worker-role muted small">{role}</div>}
      {pickingModel && (
        <ModelDialog
          title={`Model of role ${w.name}`}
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
      <div className="role-workers" role="list" aria-label={`Workers of role ${w.name}`}>
        {places.map((p) => (
          <WorkerRow
            key={p.key}
            projectId={projectId}
            w={w}
            place={p}
            labelEdit={{ editing: editing === p.key, onEdit: () => setEditing(p.key), onSave: saveLabels(p.key), onCancel: () => setEditing(null) }}
            onFilter={onFilter}
            activeLabel={activeLabel}
            canManage={canManage}
            onChanged={onChanged}
            onError={setErr}
          />
        ))}
      </div>
      {err && <div className="err-line small">{err}</div>}
    </div>
  );
}

/**
 * One worker: the role in one place. Shows the place, busy state and memory (with reset) and its labels; a worktree the
 * role owns also shows its git state and merge / abandon (both delete things, so they say what).
 */
function WorkerRow({
  projectId,
  w,
  place,
  labelEdit,
  onFilter,
  activeLabel,
  canManage,
  onChanged,
  onError,
}: {
  projectId: string;
  w: Worker;
  place: WorkerPlace<WorktreeInfo>;
  labelEdit: LabelEdit;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
  canManage: boolean;
  onChanged: () => void;
  onError: (m: string | null) => void;
}) {
  const { editing, onEdit, onSave, onCancel } = labelEdit;
  const { working, run: act } = useAction(onError);
  const { key, kind } = place;
  const t = place.worktree;
  const slot = w.instances?.[key];
  const busy = !!slot?.busy;
  const mem = !!slot?.session_id;
  const labels = instanceLabels(w, key);
  const name = workerLabel(w.name, key);
  const where = key === "" ? "the main workspace" : `worktree ${key}`;
  const running = (t?.active_runs.length ?? 0) > 0;
  const run = (fn: () => Promise<unknown>) => act(fn, { after: onChanged });
  const reset = () =>
    act(() => api.resetWorker(projectId, w.name, key === "" ? "main" : key), {
      confirmText: `Reset the memory of worker ${name} (role ${w.name} in ${where})? Its next task there starts a fresh session.`,
      after: onChanged,
    });
  const merge = () => {
    if (!t) return;
    if (
      !confirm(
        `Merge worktree ${t.id}?\n\nIts branch ${t.branch} is rebased onto ${t.base} and ${t.base} is fast-forwarded (${t.ahead ?? "?"} commit(s)).\n\nAfterwards this DELETES:\n • the worktree folder ${t.path}\n • the branch ${t.branch} (it is merged)\n • the memory of every worker in this worktree\n\nIf there are conflicts nothing is changed.`,
      )
    )
      return;
    void run(() => api.mergeWorktree(projectId, t.id));
  };
  const abandon = () => {
    if (!t) return;
    const lost = t.ahead ?? 0;
    const dirty = t.dirty ?? 0;
    if (
      !confirm(
        `Abandon worktree ${t.id}?\n\nThis DELETES:\n • the worktree folder ${t.path}\n • the branch ${t.branch}${lost > 0 ? ` — ${lost} commit(s) not in ${t.base} will be LOST` : ""}\n${dirty > 0 ? ` • ${dirty} file(s) with uncommitted changes — LOST\n` : ""} • the memory of every worker in this worktree\n\nUse merge instead to keep the work.`,
      )
    )
      return;
    void run(() => api.removeWorktree(projectId, t.id, lost > 0 || dirty > 0));
  };
  const placeText = kind === "main" ? "⌂ main workspace" : `⎇ ${t?.name ?? (key.split("/").slice(1).join("/") || key)}`;
  const placeTitle = kind === "main" ? "The project workspace" : t ? `Worktree ${t.id}: ${t.path}` : `Worktree ${key}`;
  return (
    <div role="listitem">
      <div className="worktree-row small instance-link worker-place" {...rowLink(agentHref(projectId, w.name, key), `Worker ${name}: activity`)} title={`Worker ${name}: role ${w.name} in ${where}. Open its activity`}>
        <span className={`worker-dot ${busy ? "busy" : mem ? "mem" : "fresh"}`} />
        <span className="mono" title={placeTitle}>
          {placeText}
        </span>
        {kind === "shared" && t && <span className="muted tiny" title={`This worktree is owned by role ${t.worker}; ${w.name} works there too`}>in {t.worker}'s worktree</span>}
        {kind === "gone" && <span className="muted tiny">worktree gone</span>}
        {kind === "owned" && t && (
          <>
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
          </>
        )}
        <span className={`tag ${busy ? "st-running" : mem ? "tag-mem" : ""}`} title={mem ? `session ${slot?.session_id}${slot?.cwd ? ` in ${slot.cwd}` : ""}` : "No session yet: its first task starts a fresh one"}>
          {busy ? "◐ working" : mem ? "memory" : "fresh"}
        </span>
        <div className="spacer" />
        {canManage && (
          <>
            {!editing && (
              <button className="link small" onClick={onEdit} title="Edit the labels of this worker (what it is dedicated to)">
                edit labels
              </button>
            )}
            {mem && (
              <button className="link small" disabled={busy || working} onClick={() => void reset()} title="Forget this worker's memory: its next task here starts a fresh session">
                reset memory
              </button>
            )}
            {kind === "owned" && t && (
              <>
                <button className="link small" disabled={working || running || !t.exists || (t.ahead ?? 0) === 0} onClick={merge} title="Rebase onto the base, fast-forward it, then remove the worktree and branch">
                  merge
                </button>
                <button className="link small danger-link" disabled={working || running} onClick={abandon} title="Delete the worktree folder, branch and the memory of the workers there">
                  abandon
                </button>
              </>
            )}
          </>
        )}
        <span className="link-chev" aria-hidden="true">›</span>
      </div>
      <InstanceLabels labels={labels} editing={editing} onFilter={onFilter} activeLabel={activeLabel} onSave={onSave} onCancel={onCancel} />
    </div>
  );
}

/** The label editor of one worker: whether it is open and what its buttons do. */
interface LabelEdit {
  editing: boolean;
  onEdit: () => void;
  onSave: (labels: string[]) => Promise<void>;
  onCancel: () => void;
}

/** Pick a built-in type, name the role and optionally add extra instructions. */
function AddRoleModal({ projectId, types, existing, onClose, onAdded }: { projectId: string; types: WorkerType[]; existing: string[]; onClose: () => void; onAdded: () => void }) {
  const [typeId, setTypeId] = useState(types[0]?.id ?? "");
  const [name, setName] = useState(() => suggestWorkerName(types[0]?.id ?? "role", existing));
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
    <Modal title="Add role" onClose={onClose}>
      <div className="muted small">
        A role linked to a built-in type: its instructions, model and tools come from the type. It gets one worker in the main workspace, and one more in
        each worktree it works in.
      </div>
      <div className="worker-types" role="radiogroup" aria-label="Type">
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
        role name
        <input aria-label="Role name" value={name} onChange={(e) => setName(e.target.value)} />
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
