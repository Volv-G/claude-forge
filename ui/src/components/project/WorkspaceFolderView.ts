import { createElement as h } from "react";
import { canCheckWorkspace, workspaceConfirmations } from "../../util/workspaceChange.ts";
import type { WorkspacePlan } from "../../api/types";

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

/** The workspace row: the path, and for users who manage the project Change → Check → Confirm change.
 * A `.ts` file with `createElement` so the node test runner can render it. */
export function WorkspaceFolderView(p: WorkspaceFolderViewProps) {
  const confirmations = p.plan ? workspaceConfirmations(p.plan) : [];
  const edit = h(
    "div",
    { className: "workspace-edit" },
    h("input", {
      type: "text",
      "aria-label": "Workspace folder",
      value: p.input,
      disabled: p.working || !!p.plan,
      placeholder: "Absolute path of the folder",
      onChange: (e: { target: { value: string } }) => p.onInput(e.target.value),
    }),
    !p.plan &&
      h("button", { className: "small", disabled: p.working || !canCheckWorkspace(p.input, p.workspace), onClick: p.onCheck, title: "Check the folder; nothing changes yet" }, "Check"),
    p.plan &&
      h(
        "div",
        { className: "callout small" },
        h("div", null, "Change to ", h("code", null, p.plan.workspace), "? Prime starts a fresh session and every worker's session is reset; runs and chat history stay."),
        confirmations.length > 0 && h("ul", null, confirmations.map((c) => h("li", { key: c }, c))),
        h("button", { className: "small", disabled: p.working, onClick: p.onConfirm }, "Confirm change"),
      ),
    h("button", { className: "link small", disabled: p.working, onClick: p.onCancel }, "cancel"),
  );
  return h(
    "span",
    { className: "workspace-folder" },
    h("code", { className: "workspace-path" }, p.workspace),
    p.canChange && !p.editing && h("button", { className: "link small", onClick: p.onStart, title: "Change the project's workspace folder" }, "change"),
    p.editing && edit,
    p.err && h("div", { className: "err-line small" }, p.err),
  );
}
