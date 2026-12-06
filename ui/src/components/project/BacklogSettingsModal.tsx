import { useState } from "react";
import type { Backlog, BacklogSettings, FailurePolicy } from "../../api/types";
import { failurePolicyOf, parseLanes } from "../../util/backlogForm";
import { policyOfSelect, policySelectValue } from "../../util/reviews";
import { Modal } from "../ui/Modal";


const lanesText = (l: Record<string, number>) => Object.entries(l).map(([k, v]) => `${k}=${v}`).join(", ");
const failureValue = (p: FailurePolicy): string => (typeof p === "string" ? p : `retry ${p.retry.max}`);

/** The limits and policies of a backlog (the settings of docs/design/backlog.md, section 4). */
export function BacklogSettingsModal({ backlog, onClose, onSave }: { backlog: Backlog; onClose: () => void; onSave: (settings: Partial<BacklogSettings>) => Promise<void> }) {
  const s = backlog.settings;
  const [maxConcurrency, setMax] = useState(String(s.max_concurrency));
  const [lanes, setLanes] = useState(lanesText(s.lanes));
  const [onFailure, setOnFailure] = useState(failureValue(s.on_failure));
  const [merge, setMerge] = useState<string>(s.merge);
  const [budget, setBudget] = useState(s.budget_usd != null ? String(s.budget_usd) : "");
  const [maxWorktrees, setMaxWorktrees] = useState(String(s.max_worktrees));
  const [base, setBase] = useState(s.base ?? "");
  const [keepOpen, setKeepOpen] = useState(s.keep_open);
  const [notify, setNotify] = useState<string>(s.notify);
  const [yieldTo, setYieldTo] = useState(s.yield_to_interactive);
  const [autoResolve, setAutoResolve] = useState(s.auto_resolve_conflicts ?? true);
  const [humanReview, setHumanReview] = useState(policySelectValue(s.human_review));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    try {
      await onSave({
        max_concurrency: Math.max(1, Number(maxConcurrency) || 1),
        lanes: parseLanes(lanes),
        on_failure: failurePolicyOf(onFailure) ?? "ask",
        merge: merge as BacklogSettings["merge"],
        budget_usd: budget.trim() ? Number(budget) : null,
        max_worktrees: Math.max(1, Number(maxWorktrees) || 1),
        base: base.trim() || null,
        keep_open: keepOpen,
        notify: notify as BacklogSettings["notify"],
        yield_to_interactive: yieldTo,
        auto_resolve_conflicts: autoResolve,
        human_review: policyOfSelect(humanReview),
      });
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title="Backlog settings" onClose={onClose}>
      <div className="bl-two">
        <div>
          <label className="small muted">Items at once</label>
          <input aria-label="Items at once" type="number" min={1} value={maxConcurrency} onChange={(e) => setMax(e.target.value)} />
        </div>
        <div>
          <label className="small muted">Worktrees open (unmerged)</label>
          <input aria-label="Worktrees open" type="number" min={1} value={maxWorktrees} onChange={(e) => setMaxWorktrees(e.target.value)} />
        </div>
      </div>
      <label className="small muted">Lanes: how many items of a lane run at once (default 1)</label>
      <input aria-label="Lanes" value={lanes} placeholder="backend=2, frontend=1" onChange={(e) => setLanes(e.target.value)} />
      <div className="bl-two">
        <div>
          <label className="small muted">When an item fails</label>
          <select aria-label="Default on failure" value={onFailure} onChange={(e) => setOnFailure(e.target.value)}>
            <option value="ask">Ask me</option>
            <option value="skip">Carry on</option>
            <option value="stop">Pause the backlog</option>
            <option value="retry 2">Retry twice, then ask</option>
          </select>
        </div>
        <div>
          <label className="small muted">Worktrees when done</label>
          <select aria-label="Default merge policy" value={merge} onChange={(e) => setMerge(e.target.value)}>
            <option value="ask">Ask me</option>
            <option value="on_success">Merge at once</option>
            <option value="never">Leave them</option>
          </select>
        </div>
      </div>
      <div className="bl-two">
        <div>
          <label className="small muted">Budget in USD (pauses when crossed)</label>
          <input aria-label="Budget" type="number" min={0} value={budget} placeholder="none" onChange={(e) => setBudget(e.target.value)} />
        </div>
        <div>
          <label className="small muted">Base branch for new worktrees</label>
          <input aria-label="Base branch" value={base} placeholder="the workspace branch" onChange={(e) => setBase(e.target.value)} />
        </div>
      </div>
      <label className="small muted">Human review of the items' changes</label>
      <select aria-label="Human review" value={humanReview} onChange={(e) => setHumanReview(e.target.value)}>
        <option value="inherit">Inherit from the project</option>
        <option value="always">Always ask</option>
        <option value="until_waived">Ask until waived</option>
        <option value="never">Never ask</option>
      </select>
      <label className="small muted">Messages to Prime</label>
      <select aria-label="Notify" value={notify} onChange={(e) => setNotify(e.target.value)}>
        <option value="all">Everything (grouped)</option>
        <option value="failures">Failures, waits and pauses</option>
        <option value="none">None</option>
      </select>
      <label className="small">
        <input type="checkbox" checked={keepOpen} onChange={(e) => setKeepOpen(e.target.checked)} /> Wait for new items when empty (otherwise it is done)
      </label>
      <label className="small">
        <input type="checkbox" checked={yieldTo} onChange={(e) => setYieldTo(e.target.checked)} /> Don't start items while the agent slots are full
      </label>
      <label className="small">
        <input type="checkbox" checked={autoResolve} onChange={(e) => setAutoResolve(e.target.checked)} /> When a merge conflicts, let the item's role try to resolve it once before asking me
      </label>
      {err && <div className="callout error small">{err}</div>}
      <div className="pv-row">
        <button className="btn primary small" disabled={busy} onClick={() => void submit()}>
          Save
        </button>
        <button className="btn small" onClick={onClose}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}
