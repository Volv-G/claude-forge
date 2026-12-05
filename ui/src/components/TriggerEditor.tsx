import { useState } from "react";
import { api, ApiError } from "../api/client";
import type { Trigger, TriggerInput, TriggerSource, TriggerTarget } from "../api/types";
import { equalsText, parseArguments, parseEquals } from "../util/triggers";
import { Modal } from "./ui/Modal";
import type { TriggerChoices } from "./TriggersSection";

type SourceKind = TriggerSource["kind"];
type TargetKind = TriggerTarget["kind"];

const SOURCE_KINDS: [SourceKind, string][] = [
  ["schedule", "Schedule"],
  ["webhook", "Webhook"],
  ["event", "Forge event"],
  ["manual", "Manual only"],
];
const TARGET_KINDS: [TargetKind, string][] = [
  ["run", "Start a run"],
  ["prime", "Message Prime"],
  ["worker", "Message a role's worker"],
];
const EVENT_SOURCES = ["", "schedule", "webhook", "run", "page", "question", "pin", "backlog", "manual", "system"];

const TEMPLATE_HELP = "Templates: {{ event.type }}, {{ event.data.<path> }}, {{ event.actor.name }}; webhooks also {{ body.<path> }}, {{ headers.<name> }}, {{ query.<name> }}.";

/** Create or edit a trigger. */
export function TriggerEditor({
  projectId,
  trigger,
  choices,
  onClose,
  onSaved,
}: {
  projectId: string;
  trigger: Trigger | null;
  choices: TriggerChoices;
  onClose: () => void;
  onSaved: (t: Trigger, created: boolean) => void;
}) {
  const src = trigger?.source;
  const tgt = trigger?.target;
  const [name, setName] = useState(trigger?.name ?? "");
  const [sourceKind, setSourceKind] = useState<SourceKind>(src?.kind ?? "schedule");
  // schedule
  const [mode, setMode] = useState<"cron" | "every">(src?.kind === "schedule" && src.every ? "every" : "cron");
  const [cron, setCron] = useState(src?.kind === "schedule" ? src.cron ?? "" : "0 3 * * *");
  const [every, setEvery] = useState(src?.kind === "schedule" ? src.every ?? "" : "15m");
  const [timezone, setTimezone] = useState(src?.kind === "schedule" ? src.timezone ?? "" : "");
  // webhook
  const [ghSecret, setGhSecret] = useState(src?.kind === "webhook" ? src.github_secret ?? "" : "");
  // event
  const [evType, setEvType] = useState(src?.kind === "event" ? src.type : "run.failed");
  const [evKind, setEvKind] = useState(src?.kind === "event" ? src.source_kind ?? "" : "");
  const [evId, setEvId] = useState(src?.kind === "event" ? src.source_id ?? "" : "");
  const [wheres, setWheres] = useState<{ path: string; equals: string }[]>(src?.kind === "event" ? (src.where ?? []).map((w) => ({ path: w.path, equals: equalsText(w.equals) })) : []);
  // target
  const [targetKind, setTargetKind] = useState<TargetKind>(tgt?.kind ?? "run");
  const [pipeline, setPipeline] = useState(tgt?.kind === "run" ? tgt.pipeline : choices.pipelines[0] ?? "");
  const [argsText, setArgsText] = useState(tgt?.kind === "run" && tgt.arguments && Object.keys(tgt.arguments).length ? JSON.stringify(tgt.arguments, null, 2) : "");
  const [worktree, setWorktree] = useState((tgt?.kind === "run" || tgt?.kind === "worker" ? tgt.worktree : "") ?? "");
  const [label, setLabel] = useState(tgt?.kind === "run" ? tgt.label ?? "" : "");
  const [message, setMessage] = useState(tgt?.kind === "prime" || tgt?.kind === "worker" ? tgt.message : "");
  const [worker, setWorker] = useState(tgt?.kind === "worker" ? tgt.name : choices.workers[0] ?? "");
  // behaviour
  const [overlap, setOverlap] = useState<Trigger["overlap"]>(trigger?.overlap ?? "skip");
  const [maxFirings, setMaxFirings] = useState(trigger?.caps.max_firings_per_day?.toString() ?? "");
  const [maxCost, setMaxCost] = useState(trigger?.caps.max_cost_usd_per_day?.toString() ?? "");

  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const build = (): TriggerInput | string => {
    if (!name.trim()) return "Give the trigger a name.";
    let source: TriggerSource;
    switch (sourceKind) {
      case "schedule":
        source = { kind: "schedule", ...(mode === "cron" ? { cron: cron.trim() } : { every: every.trim() }), ...(timezone.trim() ? { timezone: timezone.trim() } : {}) };
        break;
      case "webhook":
        source = { kind: "webhook", ...(ghSecret.trim() ? { github_secret: ghSecret.trim() } : {}) };
        break;
      case "event":
        source = {
          kind: "event",
          type: evType.trim(),
          ...(evKind ? { source_kind: evKind } : {}),
          ...(evId.trim() ? { source_id: evId.trim() } : {}),
          ...(wheres.some((w) => w.path.trim()) ? { where: wheres.filter((w) => w.path.trim()).map((w) => ({ path: w.path.trim(), equals: parseEquals(w.equals) })) } : {}),
        };
        break;
      default:
        source = { kind: "manual" };
    }
    let target: TriggerTarget;
    if (targetKind === "run") {
      const a = parseArguments(argsText);
      if ("error" in a) return a.error;
      target = { kind: "run", pipeline, arguments: a.value, ...(worktree ? { worktree } : {}), ...(label.trim() ? { label: label.trim() } : {}) };
    } else if (targetKind === "prime") {
      target = { kind: "prime", message };
    } else {
      target = { kind: "worker", name: worker, ...(worktree ? { worktree } : {}), message };
    }
    const caps: Trigger["caps"] = {};
    if (maxFirings.trim()) caps.max_firings_per_day = Number(maxFirings);
    if (maxCost.trim()) caps.max_cost_usd_per_day = Number(maxCost);
    if ((caps.max_firings_per_day !== undefined && !Number.isInteger(caps.max_firings_per_day)) || (caps.max_cost_usd_per_day !== undefined && Number.isNaN(caps.max_cost_usd_per_day))) {
      return "Caps must be numbers.";
    }
    return { name: name.trim(), source, target, overlap, caps };
  };

  const save = async () => {
    const input = build();
    if (typeof input === "string") {
      setErr(input);
      return;
    }
    setBusy(true);
    setErr(null);
    try {
      if (trigger) {
        const r = await api.updateTrigger(projectId, trigger.id, input);
        onSaved(r.trigger, false);
      } else {
        const r = await api.createTrigger(projectId, input);
        onSaved(r.trigger, true);
      }
    } catch (e) {
      setErr((e as ApiError).message);
    } finally {
      setBusy(false);
    }
  };

  const worktreeSelect = (
    <label className="field">
      <span className="field-label">worktree</span>
      <select value={worktree} onChange={(e) => setWorktree(e.target.value)}>
        <option value="">(main workspace)</option>
        {choices.worktrees.map((w) => (
          <option key={w} value={w}>
            {w}
          </option>
        ))}
        {worktree && !choices.worktrees.includes(worktree) && <option value={worktree}>{worktree} (missing)</option>}
      </select>
    </label>
  );

  return (
    <Modal title={trigger ? `Edit trigger — ${trigger.name}` : "New trigger"} onClose={onClose} className="trg-editor">
      <div className="form">
        <label className="field">
          <span className="field-label">name</span>
          <input autoFocus type="text" value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Nightly tests" />
        </label>

        <div className="trg-group">
          <div className="trg-group-h">When</div>
          <label className="field">
            <span className="field-label">source</span>
            <select value={sourceKind} onChange={(e) => setSourceKind(e.target.value as SourceKind)}>
              {SOURCE_KINDS.map(([k, l]) => (
                <option key={k} value={k}>
                  {l}
                </option>
              ))}
            </select>
          </label>
          {sourceKind === "schedule" && (
            <>
              <div className="trg-seg" role="radiogroup" aria-label="schedule type">
                <button type="button" className={`btn small${mode === "cron" ? " primary" : ""}`} onClick={() => setMode("cron")}>
                  Cron
                </button>
                <button type="button" className={`btn small${mode === "every" ? " primary" : ""}`} onClick={() => setMode("every")}>
                  Every
                </button>
              </div>
              {mode === "cron" ? (
                <label className="field">
                  <span className="field-label">cron</span>
                  <span className="field-desc">5 fields: minute hour day-of-month month day-of-week, e.g. <code>0 3 * * *</code> or <code>*/15 * * * mon-fri</code>.</span>
                  <input type="text" className="mono" value={cron} onChange={(e) => setCron(e.target.value)} />
                </label>
              ) : (
                <label className="field">
                  <span className="field-label">every</span>
                  <span className="field-desc">A number and a unit: <code>30s</code> (minimum), <code>15m</code>, <code>2h</code>, <code>1d</code>.</span>
                  <input type="text" className="mono" value={every} onChange={(e) => setEvery(e.target.value)} />
                </label>
              )}
              <label className="field">
                <span className="field-label">timezone</span>
                <span className="field-desc">IANA name, e.g. <code>Europe/Berlin</code>. Empty: the server's local zone. Missed runs (server down) are skipped.</span>
                <input type="text" value={timezone} onChange={(e) => setTimezone(e.target.value)} placeholder="server local" />
              </label>
            </>
          )}
          {sourceKind === "webhook" && (
            <>
              <div className="callout small">
                A public URL <code>…/hooks/{projectId}/&lt;id&gt;</code> that starts it when POSTed to with the trigger's secret. The secret is generated and shown once after saving.
              </div>
              <label className="field">
                <span className="field-label">GitHub secret (optional)</span>
                <span className="field-desc">Verify GitHub's <code>X-Hub-Signature-256</code> instead of sending our secret. Use the same string in the GitHub webhook settings.</span>
                <input type="text" value={ghSecret} onChange={(e) => setGhSecret(e.target.value)} placeholder="none" autoComplete="off" />
              </label>
            </>
          )}
          {sourceKind === "event" && (
            <>
              <label className="field">
                <span className="field-label">event type</span>
                <span className="field-desc">Exact (<code>run.failed</code>) or a prefix ending with a dot (<code>page.</code>).</span>
                <input type="text" className="mono" value={evType} onChange={(e) => setEvType(e.target.value)} />
              </label>
              <div className="trg-row2">
                <label className="field">
                  <span className="field-label">from</span>
                  <select value={evKind} onChange={(e) => setEvKind(e.target.value)}>
                    {EVENT_SOURCES.map((k) => (
                      <option key={k} value={k}>
                        {k || "(any source)"}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="field">
                  <span className="field-label">source id</span>
                  <input type="text" value={evId} onChange={(e) => setEvId(e.target.value)} placeholder="any" />
                </label>
              </div>
              <div className="field">
                <span className="field-label">where (all must match)</span>
                <span className="field-desc">A path into the event's data, e.g. <code>pipeline</code> or <code>items[0].name</code>, and the value it must equal.</span>
                {wheres.map((w, i) => (
                  <div key={i} className="trg-where">
                    <input type="text" className="mono" value={w.path} placeholder="path" onChange={(e) => setWheres(wheres.map((x, j) => (j === i ? { ...x, path: e.target.value } : x)))} />
                    <span className="muted">=</span>
                    <input type="text" value={w.equals} placeholder="value" onChange={(e) => setWheres(wheres.map((x, j) => (j === i ? { ...x, equals: e.target.value } : x)))} />
                    <button type="button" className="btn ghost small" aria-label="Remove condition" onClick={() => setWheres(wheres.filter((_, j) => j !== i))}>
                      ✕
                    </button>
                  </div>
                ))}
                <button type="button" className="btn small" onClick={() => setWheres([...wheres, { path: "", equals: "" }])}>
                  + condition
                </button>
              </div>
            </>
          )}
          {sourceKind === "manual" && <div className="muted small">Only fires when you use “Fire now” (or Prime fires it).</div>}
        </div>

        <div className="trg-group">
          <div className="trg-group-h">Then</div>
          <label className="field">
            <span className="field-label">target</span>
            <select value={targetKind} onChange={(e) => setTargetKind(e.target.value as TargetKind)}>
              {TARGET_KINDS.map(([k, l]) => (
                <option key={k} value={k}>
                  {l}
                </option>
              ))}
            </select>
          </label>
          {targetKind === "run" && (
            <>
              <label className="field">
                <span className="field-label">pipeline</span>
                <select value={pipeline} onChange={(e) => setPipeline(e.target.value)}>
                  {choices.pipelines.length === 0 && <option value="">(no pipelines yet)</option>}
                  {choices.pipelines.map((p) => (
                    <option key={p} value={p}>
                      {p}
                    </option>
                  ))}
                  {pipeline && !choices.pipelines.includes(pipeline) && <option value={pipeline}>{pipeline} (missing)</option>}
                </select>
              </label>
              <label className="field">
                <span className="field-label">arguments (JSON)</span>
                <span className="field-desc">Values may be templates. {TEMPLATE_HELP}</span>
                <textarea className="mono" rows={5} value={argsText} onChange={(e) => setArgsText(e.target.value)} placeholder={'{\n  "task": "Review {{ body.ref }}"\n}'} spellCheck={false} />
              </label>
              {worktreeSelect}
              <label className="field">
                <span className="field-label">run label (optional)</span>
                <input type="text" value={label} onChange={(e) => setLabel(e.target.value)} placeholder="defaults to the trigger name" />
              </label>
            </>
          )}
          {targetKind === "prime" && (
            <label className="field">
              <span className="field-label">message to Prime</span>
              <span className="field-desc">{TEMPLATE_HELP}</span>
              <textarea rows={4} value={message} onChange={(e) => setMessage(e.target.value)} placeholder="Run {{ event.data.run_id }} failed. Find out why." />
            </label>
          )}
          {targetKind === "worker" && (
            <>
              <label className="field">
                <span className="field-label">role</span>
                <span className="field-desc">The worker is this role in the place chosen below (the main workspace or a worktree).</span>
                <select value={worker} onChange={(e) => setWorker(e.target.value)}>
                  {choices.workers.length === 0 && <option value="">(no roles yet)</option>}
                  {choices.workers.map((w) => (
                    <option key={w} value={w}>
                      {w}
                    </option>
                  ))}
                  {worker && !choices.workers.includes(worker) && <option value={worker}>{worker} (missing)</option>}
                </select>
              </label>
              {worktreeSelect}
              <label className="field">
                <span className="field-label">message to the worker</span>
                <span className="field-desc">Runs as a one-node run (visible in the runs list). {TEMPLATE_HELP}</span>
                <textarea rows={4} value={message} onChange={(e) => setMessage(e.target.value)} />
              </label>
            </>
          )}
        </div>

        <div className="trg-group">
          <div className="trg-group-h">Limits</div>
          <label className="field">
            <span className="field-label">if the previous run is still going</span>
            <select value={overlap} onChange={(e) => setOverlap(e.target.value as Trigger["overlap"])}>
              <option value="skip">skip this firing (default)</option>
              <option value="queue">queue one firing until it ends</option>
              <option value="parallel">start another run</option>
            </select>
          </label>
          <div className="trg-row2">
            <label className="field">
              <span className="field-label">max firings / day</span>
              <input type="text" inputMode="numeric" value={maxFirings} onChange={(e) => setMaxFirings(e.target.value)} placeholder="no limit" />
            </label>
            <label className="field">
              <span className="field-label">max cost $ / day</span>
              <input type="text" inputMode="decimal" value={maxCost} onChange={(e) => setMaxCost(e.target.value)} placeholder="no limit" />
            </label>
          </div>
          <div className="muted tiny">Reaching a limit pauses the trigger and posts a notice in the chat. There are no limits by default.</div>
        </div>

        {err && <div className="callout error">{err}</div>}
        <div className="modal-actions">
          <button className="btn" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button className="btn primary" onClick={() => void save()} disabled={busy}>
            {busy ? "Saving…" : trigger ? "Save" : "Create"}
          </button>
        </div>
      </div>
    </Modal>
  );
}
