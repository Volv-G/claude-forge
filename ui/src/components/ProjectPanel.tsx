import { Icon, WorkerIcon } from "./Icon";
import { PagesSection } from "./PagesSection";
import { useEffect, useRef, useState } from "react";
import { api, ApiError } from "../api/client";
import type { ChatStatus, PipelineDetail, Project, ProjectDetail, ProjectSummary, Worker, WorkerType, WorktreeInfo } from "../api/types";
import { workerHasMemory, workerLastUsed } from "../api/types";
import { InstanceLabels, LabelChip } from "./Labels";
import { useAuth } from "../state/auth";
import { hasRole } from "../api/types";
import { fmtCost, fmtRelative, fmtTime, navigate, useNow } from "../util/format";
import { PRIME_AGENT, activeFilter, agentHref, allInstanceLabels, filterWorkers, instanceLabels, workerInstanceKeys, workerStatusLine, workersSummary } from "../util/agents";
import { Copyable, Diagnostics, StatusPill } from "./common";
import { PipelineGraphView } from "../graph/PipelineGraphView";
import { Modal } from "./Modal";
import { overrideLines, suggestWorkerName, typeBadge } from "../util/workerTypes";
import { TriggersSection } from "./TriggersSection";
import { SessionPicker } from "./SessionPicker";

export function NewProjectModal({ onClose, onCreated }: { onClose: () => void; onCreated: (id: string) => void }) {
  const { me } = useAuth();
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [workspace, setWorkspace] = useState("");
  const [resume, setResume] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const roots = me?.policy?.workspace_roots ?? [];

  const create = async () => {
    setBusy(true);
    setErr(null);
    try {
      const p = await api.createProject({
        name: name.trim(),
        description: description.trim() || undefined,
        workspace: workspace.trim() || undefined,
        resume: (!file && resume.trim()) || undefined,
      });
      if (file) {
        try {
          await api.importPrimeSession(p.id, file);
        } catch (e) {
          alert(`The project was created, but attaching the session failed: ${(e as Error).message}\n\nYou can attach it again from the project panel.`);
        }
      }
      onCreated(p.id);
    } catch (e) {
      setErr((e as ApiError).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="New project" onClose={onClose}>
      <div className="form">
        <label className="field">
          <span className="field-label">name</span>
          <input autoFocus type="text" value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Forge UI" />
        </label>
        <label className="field">
          <span className="field-label">description</span>
          <span className="field-desc">What this project is about — Prime sees it.</span>
          <textarea rows={3} value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">workspace</span>
          <span className="field-desc">
            Directory Prime and its workers work in. Defaults to the server's workspace.
            {roots.length > 0 && (
              <>
                {" "}Must be inside:{" "}
                {roots.map((r) => (
                  <code key={r} className="mono">
                    {r}{" "}
                  </code>
                ))}
              </>
            )}
          </span>
          <input
            type="text"
            className="mono"
            value={workspace}
            onChange={(e) => setWorkspace(e.target.value)}
            placeholder={me?.policy?.default_workspace || "C:\\path\\to\\repo"}
          />
        </label>
        <label className="field">
          <span className="field-label">continue a Claude Code session (optional)</span>
          <span className="field-desc">
            Prime starts from that conversation (<code className="mono">--resume … --fork-session</code>: the original session is
            untouched). Prefer the session id: it works for sessions in folders the server can read (granted with{" "}
            <code className="mono">deploy\grant-sessions.ps1</code>). Otherwise upload the <code className="mono">.jsonl</code> from{" "}
            <code className="mono">%USERPROFILE%\.claude\projects\&lt;folder&gt;\</code> with Choose File (the server runs as its
            own account and can't read your profile).
            {!!me?.policy?.session_dirs?.length && (
              <>
                {" "}
                Sessions readable from: <code className="mono">{me.policy.session_dirs.join(", ")}</code>.
              </>
            )}
          </span>
          <input
            type="text"
            className="mono"
            value={resume}
            disabled={!!file}
            onChange={(e) => setResume(e.target.value)}
            placeholder="session id, e.g. 1bbabc3f-ff2b-41b0-98df-fd41a3a8163d"
          />
          {!file && /[\\/]/.test(resume) && (
            <span className="warn small">
              That's a path: the server opens it as its own account, which can't read your user profile. For a file on your machine,
              clear this and use Choose File below.
            </span>
          )}
          <button type="button" className="link small" disabled={!!file} onClick={() => setPicking(true)}>
            find session…
          </button>
          <input type="file" accept=".jsonl,application/x-ndjson" onChange={(e) => setFile(e.target.files?.[0] ?? null)} />
          {file && <span className="muted tiny">Uploads {file.name} ({(file.size / 1048576).toFixed(1)} MB) after creating the project.</span>}
        </label>
        {err && <div className="callout error">{err}</div>}
        <div className="modal-actions">
          <button className="btn ghost" onClick={onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!name.trim() || busy} onClick={() => void create()}>
            {busy ? "Creating…" : "Create project"}
          </button>
        </div>
      </div>
      {picking && (
        <SessionPicker
          onClose={() => setPicking(false)}
          onPick={(s) => {
            setResume(s.session_id);
            setWorkspace(s.workspace);
            if (!name.trim()) setName(s.title || "");
            setPicking(false);
          }}
        />
      )}
    </Modal>
  );
}

function PipelineModal({ projectId, name, onClose }: { projectId: string; name: string; onClose: () => void }) {
  const { can } = useAuth();
  const [detail, setDetail] = useState<PipelineDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [tab, setTab] = useState<"graph" | "yaml">("graph");
  useEffect(() => {
    api
      .projectPipeline(projectId, name)
      .then(setDetail)
      .catch((e) => setErr((e as Error).message));
  }, [projectId, name]);
  return (
    <Modal title={`Graph · ${name}`} onClose={onClose} className="modal-graph">
      {err && <div className="callout error">{err}</div>}
      {!detail && !err && <div className="muted">Loading…</div>}
      {detail && (
        <>
          {detail.spec?.description && <p className="muted">{detail.spec.description}</p>}
          <Diagnostics items={detail.diagnostics} />
          <div className="tabs">
            <button className={`tab ${tab === "graph" ? "active" : ""}`} onClick={() => setTab("graph")}>
              Graph
            </button>
            <button className={`tab ${tab === "yaml" ? "active" : ""}`} onClick={() => setTab("yaml")}>
              YAML
            </button>
          </div>
          {tab === "graph" && detail.graph ? (
            <PipelineGraphView graph={detail.graph} />
          ) : tab === "graph" ? (
            <div className="callout muted">No graph yet: fix the problems above (the graph needs every node to resolve). The YAML tab shows the source.</div>
          ) : (
            <pre className="mono yaml-view">{detail.yaml}</pre>
          )}
          <div className="modal-actions">
            <span className="mono tiny muted">{detail.file}</span>
            <div className="spacer" />
            {can("operator") && (
              <button
                className="btn primary"
                onClick={() => navigate(`#/runs/new?pipeline=${encodeURIComponent(name)}&project=${encodeURIComponent(projectId)}`)}
              >
                ▶ Run…
              </button>
            )}
          </div>
        </>
      )}
    </Modal>
  );
}

export type MenuItem = { key: string; text: string; onSelect: () => void; danger?: boolean; disabled?: boolean };

/** Compact "⋯" button with a dropdown of actions; closes on outside click, Esc and after choosing. */
export function RowMenu({ label, items }: { label: string; items: MenuItem[] }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const enabledItems = () => Array.from(box.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)') ?? []);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (box.current && !box.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    enabledItems()[0]?.focus();
    return () => document.removeEventListener("mousedown", onDown);
  }, [open]);
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && open) {
      setOpen(false);
      box.current?.querySelector<HTMLButtonElement>(".row-menu-btn")?.focus();
      e.stopPropagation();
    } else if (open && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      const els = enabledItems();
      if (els.length === 0) return;
      const i = els.indexOf(document.activeElement as HTMLButtonElement);
      els[(i + (e.key === "ArrowDown" ? 1 : els.length - 1)) % els.length].focus();
      e.preventDefault();
    } else if (e.key === "Tab") setOpen(false);
  };
  return (
    <div className="row-menu" ref={box} onKeyDown={onKey}>
      <button className="row-menu-btn" aria-label={label} title={label} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        ⋯
      </button>
      {open && (
        <div className="row-menu-pop" role="menu" aria-label={label}>
          {items.map((it) => (
            <button
              key={it.key}
              role="menuitem"
              className={`row-menu-item${it.danger ? " danger" : ""}`}
              disabled={it.disabled}
              onClick={() => {
                setOpen(false);
                // The menu unmounts with the focused item: hand focus back to the button.
                box.current?.querySelector<HTMLButtonElement>(".row-menu-btn")?.focus();
                it.onSelect();
              }}
            >
              {it.text}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** Props that make a non-anchor row open `href`; clicks on buttons/links/inputs inside it keep their own behaviour. */
function rowLink(href: string, label: string) {
  const inner = (t: EventTarget | null) => !!(t as HTMLElement | null)?.closest?.("button, a, input, textarea, select, .row-menu");
  return {
    role: "link" as const,
    tabIndex: 0,
    "aria-label": label,
    onClick: (e: React.MouseEvent) => {
      if (!inner(e.target)) navigate(href);
    },
    onKeyDown: (e: React.KeyboardEvent) => {
      if ((e.key === "Enter" || e.key === " ") && e.target === e.currentTarget) {
        e.preventDefault();
        navigate(href);
      }
    },
  };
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
}: {
  projectId: string;
  worktrees: WorktreeInfo[];
  types: WorkerType[];
  w: Worker;
  canManage: boolean;
  onChanged: () => void;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
}) {
  const [err, setErr] = useState<string | null>(null);
  // Which instance's labels are being edited: "" = main workspace, a worktree id, or null.
  const [editing, setEditing] = useState<string | null>(null);
  const [showRole, setShowRole] = useState(false);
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
  // Instances with a session whose worktree is gone: still a worker, shown as a plain row.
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
    setErr(null);
    try {
      await api.createWorktree(projectId, { worker: w.name, name });
      onChanged();
    } catch (e) {
      setErr((e as Error).message);
    }
  };
  const act = async (fn: () => Promise<unknown>, confirmText: string) => {
    if (!confirm(confirmText)) return;
    setErr(null);
    try {
      await fn();
      onChanged();
    } catch (e) {
      setErr((e as Error).message);
    }
  };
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
          <span className="muted small" title="Instances of this role: the main workspace and each worktree">
            {workersSummary(w, keys)}
          </span>
          {badge && (
            <span className={`tag ${badge.unknown ? "tag-warn" : ""}`} title={w.type ? (badge.unknown ? `Type \`${w.type}\` is not known to this Forge: the worker runs with its own role only` : `Linked to the built-in worker type \`${w.type}\`: role, model, permissions and tools come from it unless overridden`) : undefined}>
              {badge.text}
            </span>
          )}
          {(w.resolved?.model ?? w.model) && <span className="muted small">{w.resolved?.model ?? w.model}</span>}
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
          <div className="worktree-row small instance-link" {...rowLink(agentHref(projectId, w.name, ""), `${w.name}: main workspace activity`)} title="Open the activity of this instance">
            <span className="mono" title="The worker's instance in the project workspace">
              ⌂ main workspace
            </span>
            {w.instances?.[""]?.busy && <span className="st-running">◐ working</span>}
            <div className="spacer" />
            {canManage && editing !== "" && (
              <button className="link small" onClick={() => setEditing("")} title="Edit the labels of this instance">
                edit labels
              </button>
            )}
            <span className="link-chev" aria-hidden="true">›</span>
          </div>
          <InstanceLabels labels={mainLabels} editing={editing === ""} onFilter={onFilter} activeLabel={activeLabel} onSave={saveLabels("")} onCancel={() => setEditing(null)} />
        </>
      )}
      {orphans.map((k) => (
        <div key={k} className="worktree-row small instance-link" {...rowLink(agentHref(projectId, w.name, k), `${w.name}: ${k} activity`)} title="Open the activity of this instance">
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
          editing={editing === t.id}
          onEditLabels={() => setEditing(t.id)}
          onCancelEdit={() => setEditing(null)}
          onSaveLabels={saveLabels(t.id)}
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
  const entries = Object.entries(w.instances ?? {}).filter(([, i]) => i.session_id);
  if (entries.length === 0) return null;
  const reset = async (key: string) => {
    const where = key === "" ? "the main workspace" : `worktree ${key}`;
    if (!confirm(`Reset ${w.name}'s memory in ${where}? Its next task there starts a fresh session.`)) return;
    setErr(null);
    try {
      await api.resetWorker(projectId, w.name, key === "" ? "main" : key);
      onChanged();
    } catch (e) {
      setErr((e as Error).message);
    }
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
  editing,
  onEditLabels,
  onCancelEdit,
  onSaveLabels,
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
  editing: boolean;
  onEditLabels: () => void;
  onCancelEdit: () => void;
  onSaveLabels: (labels: string[]) => Promise<void>;
  onFilter?: (label: string) => void;
  activeLabel?: string | null;
  canManage: boolean;
  onChanged: () => void;
  onError: (m: string | null) => void;
}) {
  const [working, setWorking] = useState(false);
  const running = t.active_runs.length > 0;
  const run = async (fn: () => Promise<unknown>) => {
    onError(null);
    setWorking(true);
    try {
      await fn();
      onChanged();
    } catch (e) {
      onError((e as Error).message);
    } finally {
      setWorking(false);
    }
  };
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
            <button className="link small" onClick={onEditLabels} title="Edit the labels of this instance (what it is dedicated to)">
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
    <InstanceLabels labels={labels} editing={editing} onFilter={onFilter} activeLabel={activeLabel} onSave={onSaveLabels} onCancel={onCancelEdit} />
    </>
  );
}

function ProjectActions({
  p,
  busy,
  anyRunning,
  canManage,
  onChanged,
  onDeleted,
}: {
  p: ProjectDetail["project"];
  busy: boolean;
  anyRunning: boolean;
  canManage: boolean;
  onChanged: () => void;
  onDeleted: () => void;
}) {
  const { me } = useAuth();
  const isAdmin = !me?.auth_enabled || hasRole(me?.user?.role, "admin");
  const [err, setErr] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [picking, setPicking] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);
  const blocked = busy ? "Prime is working; stop it first" : anyRunning ? "The project has active runs" : null;

  const act = async (fn: () => Promise<unknown>, after: () => void, confirmText?: string) => {
    if (confirmText && !confirm(confirmText)) return;
    setErr(null);
    setWorking(true);
    try {
      await fn();
      after();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setWorking(false);
    }
  };
  if (!canManage) return null;
  return (
    <div className="pactions">
      {!p.archived_at && (
        <>
          <button
            className="link small"
            disabled={working || busy}
            title={busy ? "Stop Prime first" : "Prime continues an existing Claude Code session (by id, or upload its .jsonl)"}
            onClick={() => {
              const dirs = me?.policy?.session_dirs ?? [];
              const sid = window.prompt(
                "Session id to attach (works for folders granted with deploy\\grant-sessions.ps1).\nLeave empty to upload a .jsonl file instead." +
                  (dirs.length ? `\nSessions readable from: ${dirs.join(", ")}` : ""),
                "",
              );
              if (sid === null) return;
              const id = sid.trim();
              if (id)
                void act(
                  () => api.importPrimeSessionById(p.id, id),
                  onChanged,
                  `Attach session ${id}? Prime's next message continues it${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
              else fileRef.current?.click();
            }}
          >
            attach session…
          </button>
          <button className="link small" disabled={working || busy} onClick={() => setPicking(true)}>
            find session…
          </button>
          {picking && (
            <SessionPicker
              onClose={() => setPicking(false)}
              onPick={(s) => {
                setPicking(false);
                void act(
                  () => api.importPrimeSessionById(p.id, s.session_id),
                  onChanged,
                  `Attach session ${s.title || s.session_id} (${s.workspace})? Prime's next message continues it${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
              }}
            />
          )}
          <input
            ref={fileRef}
            type="file"
            accept=".jsonl,application/x-ndjson"
            hidden
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = "";
              if (f)
                void act(
                  () => api.importPrimeSession(p.id, f),
                  onChanged,
                  `Attach ${f.name}? Prime's next message continues that session${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
            }}
          />
        </>
      )}
      {canManage && !p.archived_at && (
        <button
          className="link small"
          disabled={working}
          title={p.paused_at ? "Let Prime and runs start again" : "No new Prime turns or runs; messages queue and nothing running is cancelled"}
          onClick={() => act(() => (p.paused_at ? api.resumeProject(p.id) : api.pauseProject(p.id)), onChanged)}
        >
          {p.paused_at ? "resume" : "pause"}
        </button>
      )}
      {p.archived_at ? (
        <button className="link small" disabled={working} onClick={() => act(() => api.updateProject(p.id, { archived: false }), onChanged)}>
          restore
        </button>
      ) : (
        <button
          className="link small"
          disabled={working || !!blocked}
          title={blocked ?? "Hide the project and make it read-only (no chat, no new runs); it can be restored"}
          onClick={() => act(() => api.updateProject(p.id, { archived: true }), onChanged, `Archive “${p.name}”? It becomes read-only until restored.`)}
        >
          archive
        </button>
      )}
      {isAdmin && (
        <button
          className="link small danger-link"
          disabled={working || !!blocked}
          title={blocked ?? "Delete the project"}
          onClick={() =>
            act(
              () => api.deleteProject(p.id),
              onDeleted,
              `Delete “${p.name}”? It disappears from Forge with its chat, graphs and workers. (Its folder is kept on the server, renamed to .deleted-…; runs stay in the run history; the workspace is not touched.)`,
            )
          }
        >
          delete
        </button>
      )}
      {err && <div className="err-line small">{err}</div>}
    </div>
  );
}

/** Prime's mode ("can edit" is the default) with a toggle for users who manage projects. */
function PrimeEditMode({ p, busy, canManage, onChanged }: { p: Project; busy: boolean; canManage: boolean; onChanged: () => void }) {
  const [working, setWorking] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const canEdit = p.prime.can_edit !== false;
  const toggle = async () => {
    setErr(null);
    setWorking(true);
    try {
      await api.updateProject(p.id, { prime_can_edit: !canEdit });
      onChanged();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setWorking(false);
    }
  };
  return (
    <>
      <span className="muted" title={canEdit ? "Prime may edit files and run commands in the workspace" : "Prime can only read the workspace"}>
        {canEdit ? "can edit" : "read-only"}
      </span>
      {canManage && !p.archived_at && (
        <>
          {" "}
          <button
            className="link small"
            disabled={working || busy}
            title={busy ? "Prime is working; stop it first" : canEdit ? "Make Prime read-only" : "Let Prime edit files and run commands in the workspace"}
            onClick={() => void toggle()}
          >
            {canEdit ? "make read-only" : "allow edits"}
          </button>
        </>
      )}
      {err && <span className="err-line small"> {err}</span>}
    </>
  );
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

function ProjectDetails({
  detail,
  chat,
  onChanged,
  onDeleted,
}: {
  detail: ProjectDetail;
  chat: ChatStatus | null;
  onChanged: () => void;
  onDeleted: () => void;
}) {
  const { me } = useAuth();
  const canManage = !me?.auth_enabled || hasRole(me?.user?.role, me?.policy?.prime_role ?? "admin");
  const [pipeline, setPipeline] = useState<string | null>(null);
  const [types, setTypes] = useState<WorkerType[]>([]);
  const [addingWorker, setAddingWorker] = useState(false);
  useEffect(() => {
    let cancelled = false;
    api.workerTypes().then((t) => !cancelled && setTypes(t), () => undefined);
    return () => {
      cancelled = true;
    };
  }, []);
  const p = detail.project;
  const status = chat ?? detail.chat;
  const [labelFilter, setLabelFilter] = useState<string | null>(null);
  const allWorkers = Object.values(p.workers);
  const allLabels = allInstanceLabels(allWorkers);
  const filter = activeFilter(allLabels, labelFilter);
  const workers = filterWorkers(allWorkers, filter);
  const worktreesAll = detail.worktrees ?? [];
  const countInstances = (ws: Worker[]) => ws.reduce((n, w) => n + workerInstanceKeys(w, worktreesAll).length, 0);
  const totalInstances = countInstances(allWorkers);
  const toggleFilter = (l: string) => setLabelFilter(filter?.toLowerCase() === l.toLowerCase() ? null : l);
  const anyRunning = detail.runs.some((r) => r.status === "running");
  const now = useNow(true, anyRunning ? 1000 : 15000);

  return (
    <div className="pdetail">
      <div className="pdetail-section">
        {p.archived_at && (
          <div className="callout small">
            Archived {fmtRelative(p.archived_at)} — read-only: no chat, no new runs.
          </div>
        )}
        <ProjectActions p={p} busy={status.busy} anyRunning={anyRunning} canManage={canManage} onChanged={onChanged} onDeleted={onDeleted} />
        {p.status && (
          <p className="pdetail-status" title="Set by Prime: what the project is focused on / waiting for">
            <span className="muted tiny">Status</span> {p.status}
          </p>
        )}
        {p.paused_at && <p className="pdetail-desc"><span className="tag st-paused">paused</span> No new Prime turns or runs until resumed; messages queue.</p>}
        {p.description && <p className="pdetail-desc">{p.description}</p>}
        <div className="kv-mini">
          <span className="muted">workspace</span>
          <Copyable text={p.workspace} />
          <a className="worker-link prime-link" href={agentHref(p.id, PRIME_AGENT)} title="Open: what Prime is doing and has done">
            <Icon name="prime" size={20} /> Prime<span className="link-chev" aria-hidden="true"> ›</span>
          </a>
          <span>
            {status.busy ? <span className="st-running">◐ working</span> : <span className="muted">idle</span>}
            {status.queued > 0 && <span className="muted"> · {status.queued} queued</span>}
            <span className="muted"> · {fmtCost(status.total_cost_usd)}</span>
            {p.prime.model && <span className="muted"> · {p.prime.model}</span>}
            <span className="muted"> · </span>
            <PrimeEditMode p={p} busy={status.busy} canManage={canManage} onChanged={onChanged} />
          </span>
          {(p.prime.fork_from || p.prime.resumed_from) && (
            <>
              <span className="muted">session</span>
              <span className="small">
                {p.prime.fork_from ? (
                  <span title="Prime forks this Claude Code session on its next message">
                    continues <Copyable text={p.prime.fork_from} /> on the next message
                  </span>
                ) : (
                  <span title="Prime's conversation was forked from this Claude Code session">
                    forked from <Copyable text={p.prime.resumed_from!} />
                  </span>
                )}
              </span>
            </>
          )}
        </div>
      </div>

      <PagesSection projectId={p.id} />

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
          <WorkerRow key={w.name} projectId={p.id} types={types} worktrees={worktreesAll.filter((t) => t.worker === w.name)} w={w} canManage={canManage} onChanged={onChanged} onFilter={allWorkers.length > 6 ? toggleFilter : undefined} activeLabel={filter} />
        ))}
      </div>

      {addingWorker && <AddWorkerModal projectId={p.id} types={types} existing={allWorkers.map((w) => w.name)} onClose={() => setAddingWorker(false)} onAdded={onChanged} />}

      <div className="pdetail-section">
        <div className="pdetail-h">
          <Icon name="knowledge" size={16} /> Knowledge
          <div className="spacer" />
          <button className="link small" onClick={() => navigate(`#/projects/${encodeURIComponent(p.id)}/knowledge`)}>
            Open
          </button>
        </div>
        <div className="muted small">Notes the investigator keeps so nobody finds the same thing out twice.</div>
      </div>

      <div className="pdetail-section">
        <div className="pdetail-h">
          <Icon name="pipelines" size={16} /> Graphs <span className="muted">{detail.pipelines.length}</span>
        </div>
        {detail.pipelines.length === 0 && <div className="muted small">No graphs yet — ask Prime to build one.</div>}
        {detail.pipelines.map((pl) => (
          <div key={pl.name} className="pgraph" onClick={() => setPipeline(pl.name)}>
            <div className="pgraph-top">
              <span className="mono strong">{pl.name}</span>
              {pl.diagnostics.length > 0 && <span className="warn small">⚠ {pl.diagnostics.length}</span>}
            </div>
            {pl.description && <div className="muted small">{pl.description}</div>}
          </div>
        ))}
      </div>

      <TriggersSection
        projectId={p.id}
        canManage={canManage}
        archived={!!p.archived_at}
        choices={{ pipelines: detail.pipelines.map((pl) => pl.name), workers: allWorkers.map((w) => w.name), worktrees: (detail.worktrees ?? []).map((w) => w.id) }}
      />

      <div className="pdetail-section">
        <div className="pdetail-h">
          <Icon name="runs" size={16} /> Runs <span className="muted">{detail.runs.length}</span>
          <div className="spacer" />
          {detail.runs.length > 0 && (
            <button className="link small" onClick={() => navigate("#/runs")}>
              all runs
            </button>
          )}
        </div>
        {detail.runs.length === 0 && <div className="muted small">No runs yet.</div>}
        {detail.runs.slice(0, 15).map((r) => (
          <div key={r.id} className="prun" onClick={() => navigate(`#/runs/${encodeURIComponent(r.id)}`)}>
            <StatusPill status={r.status} paused={r.paused} />
            <span className="prun-name" title={r.label || r.pipeline_name}>
              {r.label || r.pipeline_name}
            </span>
            {r.origin === "prime" && (
              <span className="tag" title="Started by Prime">
                ✦
              </span>
            )}
            <span className="muted tiny prun-time" title={fmtTime(r.created_at)}>
              {fmtRelative(r.created_at, now)}
            </span>
          </div>
        ))}
      </div>
      {pipeline && <PipelineModal projectId={p.id} name={pipeline} onClose={() => setPipeline(null)} />}
    </div>
  );
}

export function ProjectPanel({
  projects,
  selectedId,
  detail,
  detailError,
  chat,
  switcher,
  onSelect,
  onNew,
  onChanged,
  onDeleted,
  loadError,
}: {
  /** Phone-only Chat | Project switch. */
  switcher?: React.ReactNode;
  projects: ProjectSummary[] | null;
  selectedId: string | null;
  detail: ProjectDetail | null;
  detailError: string | null;
  chat: ChatStatus | null;
  onSelect: (id: string) => void;
  onNew: (() => void) | null;
  onChanged: () => void;
  onDeleted: () => void;
  loadError: string | null;
}) {
  const active = projects?.filter((p) => !p.archived_at) ?? null;
  const archived = projects?.filter((p) => p.archived_at) ?? [];
  const [showArchived, setShowArchived] = useState(false);
  const selectedArchived = archived.some((p) => p.id === selectedId);
  const item = (p: ProjectSummary) => (
    <div key={p.id} className={`pp-item ${p.id === selectedId ? "active" : ""} ${p.archived_at ? "archived" : ""}`} onClick={() => onSelect(p.id)}>
      <div className="pp-item-top">
        <span className="strong pp-item-name">{p.name}</span>
        {p.paused_at && <span className="tag st-paused">paused</span>}
        {p.prime_busy && (
          <span className="st-running small" title="Prime is working">
            ◐
          </span>
        )}
        <div className="spacer" />
        {p.active_runs > 0 && <span className="tag st-running">{p.active_runs} running</span>}
      </div>
      <div className="muted tiny">
        {p.worker_count} workers · {p.pipeline_count} graphs · {p.run_count} runs
        {p.last_activity && <> · {fmtRelative(p.last_activity)}</>}
      </div>
    </div>
  );
  return (
    <div className="projects-panel">
      <div className="pp-head">
        <span className="pp-title">Projects</span>
        <div className="spacer" />
        {switcher}
        {onNew && (
          <button className="btn small primary" onClick={onNew}>
            + New
          </button>
        )}
      </div>
      {loadError && <div className="callout error">{loadError}</div>}
      <div className="pp-list">
        {projects === null && !loadError && <div className="muted small pad">Loading…</div>}
        {active?.length === 0 && archived.length > 0 && <div className="muted small pad">No active projects.</div>}
        {active?.map(item)}
        {archived.length > 0 && (
          <>
            <button className="pp-archived-toggle link small" onClick={() => setShowArchived((v) => !v)}>
              {showArchived || selectedArchived ? "▾" : "▸"} Archived ({archived.length})
            </button>
            {(showArchived || selectedArchived) && archived.map(item)}
          </>
        )}
      </div>
      {selectedId && (
        <div className="pp-detail">
          {detailError && <div className="callout error">{detailError}</div>}
          {!detail && !detailError && <div className="muted small pad">Loading project…</div>}
          {detail && detail.project.id === selectedId && (
            <ProjectDetails detail={detail} chat={chat} onChanged={onChanged} onDeleted={onDeleted} />
          )}
        </div>
      )}
    </div>
  );
}
