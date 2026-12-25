import { useState } from "react";
import { api } from "../../api/client";
import { useAction } from "../../state/useAction";
import { Copyable } from "../common";
import { canCheckWorkspace, workspaceConfirmFlags, workspaceConfirmations } from "../../util/workspaceChange";
import type { Project, WorkspacePlan } from "../../api/types";

export interface WorkspaceFolderViewProps {
  workspace: string;
  canChange: boolean;
  editing: boolean;
  input: string;
  plan: WorkspacePlan | null;
  working: boolean;
  err: string | null;
  onStart: () => void;
  onInput: (v: string) => void;
  onCheck: () => void;
  onConfirm: () => void;
  onCancel: () => void;
}

/** The workspace row: the path, and for users who manage the project Change → check → (confirm) → Save. */
export function WorkspaceFolderView(p: WorkspaceFolderViewProps) {
  const confirmations = p.plan ? workspaceConfirmations(p.plan) : [];
  return (
    <span className="workspace-folder">
      <Copyable text={p.workspace} />
      {p.canChange && !p.editing && (
        <>
          {" "}
          <button className="link small" onClick={p.onStart} title="Change the project's workspace folder">
            change
          </button>
        </>
      )}
      {p.editing && (
        <div className="workspace-edit">
          <input
            type="text"
            aria-label="Workspace folder"
            value={p.input}
            disabled={p.working || !!p.plan}
            placeholder="Absolute path of the folder"
            onChange={(e) => p.onInput(e.target.value)}
          />
          {!p.plan && (
            <button className="small" disabled={p.working || !canCheckWorkspace(p.input, p.workspace)} onClick={p.onCheck}>
              Save
            </button>
          )}
          {p.plan && (
            <div className="callout small">
              <div>
                Change to <code>{p.plan.workspace}</code>? Prime starts a fresh session and every worker's session is reset; runs and chat history stay.
              </div>
              {confirmations.length > 0 && (
                <ul>
                  {confirmations.map((c) => (
                    <li key={c}>{c}</li>
                  ))}
                </ul>
              )}
              <button className="small" disabled={p.working} onClick={p.onConfirm}>
                Confirm change
              </button>
            </div>
          )}
          <button className="link small" disabled={p.working} onClick={p.onCancel}>
            cancel
          </button>
        </div>
      )}
      {p.err && <div className="err-line small">{p.err}</div>}
    </span>
  );
}

export function WorkspaceFolder({ p, canManage, onChanged }: { p: Project; canManage: boolean; onChanged: () => void }) {
  const [editing, setEditing] = useState(false);
  const [input, setInput] = useState(p.workspace);
  const [plan, setPlan] = useState<WorkspacePlan | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const close = () => {
    setEditing(false);
    setPlan(null);
    setErr(null);
  };
  return (
    <WorkspaceFolderView
      workspace={p.workspace}
      canChange={canManage && !p.archived_at}
      editing={editing}
      input={input}
      plan={plan}
      working={working}
      err={err}
      onStart={() => {
        setInput(p.workspace);
        setEditing(true);
      }}
      onInput={setInput}
      onCheck={() => void run(async () => setPlan((await api.setWorkspace(p.id, { workspace: input.trim(), dry_run: true })).plan))}
      onConfirm={() => void run(async () => {
        if (!plan) return;
        await api.setWorkspace(p.id, { workspace: plan.workspace, ...workspaceConfirmFlags(plan) });
        close();
        onChanged();
      })}
      onCancel={close}
    />
  );
}
