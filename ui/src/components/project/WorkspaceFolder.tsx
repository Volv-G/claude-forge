import { useState } from "react";
import { api } from "../../api/client";
import { useAction } from "../../state/useAction";
import { workspaceConfirmFlags } from "../../util/workspaceChange";
import { WorkspaceFolderView } from "./WorkspaceFolderView.ts";
import type { Project, WorkspacePlan } from "../../api/types";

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
      onConfirm={() =>
        void run(async () => {
          if (!plan) return;
          await api.setWorkspace(p.id, { workspace: plan.workspace, ...workspaceConfirmFlags(plan) });
          close();
          onChanged();
        })
      }
      onCancel={close}
    />
  );
}
