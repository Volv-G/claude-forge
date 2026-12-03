import { Icon } from "./Icon";
import { useCallback, useEffect, useState } from "react";
import { api, ApiError } from "../api/client";
import type { Trigger, TriggerHistoryEntry } from "../api/types";
import { fmtRelative, fmtTime, useNow } from "../util/format";
import { navigate } from "../util/nav";
import { outcomeClass, outcomeText, SOURCE_ICON, stateLine, summarizeHistorySource, targetSummary, webhookUrl } from "../util/triggers";
import { Copyable } from "./common";
import { Modal } from "./ui/Modal";
import { RowMenu } from "./ui/RowMenu";
import { TriggerEditor } from "./TriggerEditor";
import "./triggers.css";

/** What the editor needs to offer choices for. */
export interface TriggerChoices {
  pipelines: string[];
  workers: string[];
  worktrees: string[];
}

/** A secret is shown in full only right after create / regenerate. */
function SecretModal({ projectId, trigger, onClose }: { projectId: string; trigger: Trigger; onClose: () => void }) {
  const secret = trigger.source.kind === "webhook" ? trigger.source.secret ?? "" : "";
  const url = webhookUrl(document.baseURI, projectId, trigger.id);
  return (
    <Modal title={`Webhook “${trigger.name}”`} onClose={onClose}>
      <div className="form trg-secret">
        <div className="callout small">Copy the secret now — it is shown in full only this once. You can regenerate it later (the old one stops working).</div>
        <div className="field">
          <span className="field-label">URL (POST)</span>
          <Copyable text={url} />
        </div>
        <div className="field">
          <span className="field-label">secret</span>
          <Copyable text={secret} />
          <span className="field-desc">
            Send it as header <code>X-Forge-Secret</code>, as <code>Authorization: Bearer …</code> or as <code>?secret=</code>.
          </span>
        </div>
        <div className="field">
          <span className="field-label">example</span>
          <code className="trg-example">{`curl -X POST ${url} -H "X-Forge-Secret: ${secret}" -H "Content-Type: application/json" -d '{}'`}</code>
        </div>
        <div className="modal-actions">
          <button className="btn primary" onClick={onClose}>
            Done
          </button>
        </div>
      </div>
    </Modal>
  );
}

function HistoryModal({ projectId, trigger, onClose }: { projectId: string; trigger: Trigger; onClose: () => void }) {
  const [rows, setRows] = useState<TriggerHistoryEntry[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    api
      .triggerHistory(projectId, trigger.id)
      .then((r) => live && setRows(r.history))
      .catch((e: ApiError) => live && setErr(e.message));
    return () => {
      live = false;
    };
  }, [projectId, trigger.id]);
  return (
    <Modal title={`History — ${trigger.name}`} onClose={onClose} className="trg-history-modal">
      {err && <div className="callout error">{err}</div>}
      {!rows && !err && <div className="muted small">Loading…</div>}
      {rows?.length === 0 && <div className="muted small">Not fired yet.</div>}
      <div className="trg-history">
        {rows?.map((h, i) => (
          <div key={`${h.at}-${i}`} className="trg-hrow">
            <span className="muted tiny trg-htime" title={fmtTime(h.at)}>
              {fmtRelative(h.at)}
            </span>
            <span className="small trg-hsrc">{summarizeHistorySource(h)}</span>
            <span className={`small trg-hout ${outcomeClass(h.outcome)}`}>{outcomeText(h.outcome)}</span>
            {h.outcome.run_id && (
              <button
                className="link small"
                onClick={() => {
                  onClose();
                  navigate(`#/runs/${encodeURIComponent(h.outcome.run_id!)}`);
                }}
              >
                run →
              </button>
            )}
          </div>
        ))}
      </div>
    </Modal>
  );
}

function TriggerRow({
  projectId,
  t,
  canManage,
  now,
  onChanged,
  onEdit,
  onHistory,
  onSecret,
}: {
  projectId: string;
  t: Trigger;
  canManage: boolean;
  now: number;
  onChanged: () => void;
  onEdit: () => void;
  onHistory: () => void;
  onSecret: (t: Trigger) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setNote(null);
    try {
      await f();
      onChanged();
    } catch (e) {
      setNote((e as ApiError).message);
    } finally {
      setBusy(false);
    }
  };
  const toggle = () => run(async () => void (await api.updateTrigger(projectId, t.id, { enabled: !t.enabled })));
  const fire = () =>
    run(async () => {
      const r = await api.fireTrigger(projectId, t.id);
      setNote(`Fired: ${outcomeText(r.outcome)}`);
    });
  const copyUrl = async () => {
    const url = webhookUrl(document.baseURI, projectId, t.id);
    try {
      await navigator.clipboard.writeText(url);
      setNote("Webhook URL copied");
    } catch {
      setNote(url);
    }
  };
  const regenerate = () => {
    if (!confirm(`Regenerate the secret of “${t.name}”? The old secret stops working at once.`)) return;
    void (async () => {
      setBusy(true);
      try {
        const r = await api.regenerateTriggerSecret(projectId, t.id);
        onChanged();
        onSecret(r.trigger);
      } catch (e) {
        setNote((e as ApiError).message);
      } finally {
        setBusy(false);
      }
    })();
  };
  const remove = () => {
    if (!confirm(`Delete the trigger “${t.name}” and its history?`)) return;
    void run(async () => void (await api.deleteTrigger(projectId, t.id)));
  };
  const items = [
    { key: "fire", text: "Fire now", onSelect: fire, disabled: !canManage },
    { key: "pause", text: t.enabled ? "Pause" : "Resume", onSelect: toggle, disabled: !canManage },
    { key: "edit", text: "Edit…", onSelect: onEdit, disabled: !canManage },
    { key: "history", text: "History…", onSelect: onHistory },
    ...(t.source.kind === "webhook"
      ? [
          { key: "copy", text: "Copy webhook URL", onSelect: copyUrl },
          { key: "secret", text: "Regenerate secret…", onSelect: regenerate, disabled: !canManage },
        ]
      : []),
    { key: "delete", text: "Delete…", onSelect: remove, danger: true, disabled: !canManage },
  ];
  return (
    <div className={`trigger-row${t.enabled ? "" : " paused"}`}>
      <div className="trigger-top">
        <span className="trigger-icon" title={t.source.kind} aria-hidden>
          {SOURCE_ICON[t.source.kind]}
        </span>
        <span className="strong trigger-name" title={t.name}>
          {t.name}
        </span>
        <div className="spacer" />
        <label className="switch" title={canManage ? (t.enabled ? "Enabled — click to pause" : "Paused — click to enable") : t.enabled ? "Enabled" : "Paused"}>
          <input type="checkbox" checked={t.enabled} disabled={busy || !canManage} onChange={() => void toggle()} aria-label={`${t.name} enabled`} />
          <span className="switch-knob" />
        </label>
        <RowMenu label={`Actions for ${t.name}`} items={items} />
      </div>
      <div className="muted tiny trigger-state" title={`${stateLine(t, fmtRelative, now)} → ${targetSummary(t.target)}`}>
        {stateLine(t, fmtRelative, now)}
      </div>
      <div className="muted tiny trigger-target">→ {targetSummary(t.target)}</div>
      {note && <div className={`tiny ${note.startsWith("Fired") || note.endsWith("copied") ? "muted" : "err-line"}`}>{note}</div>}
    </div>
  );
}

export function TriggersSection({ projectId, canManage, archived, choices }: { projectId: string; canManage: boolean; archived: boolean; choices: TriggerChoices }) {
  const [list, setList] = useState<Trigger[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [editing, setEditing] = useState<Trigger | "new" | null>(null);
  const [history, setHistory] = useState<Trigger | null>(null);
  const [secret, setSecret] = useState<Trigger | null>(null);
  const now = useNow(true, 15000);

  const load = useCallback(() => {
    api
      .triggers(projectId)
      .then((r) => {
        setList(r.triggers);
        setErr(null);
      })
      .catch((e: ApiError) => setErr(e.message));
  }, [projectId]);
  useEffect(() => {
    setList(null);
    load();
    const t = setInterval(load, 15000);
    return () => clearInterval(t);
  }, [load]);

  return (
    <div className="pdetail-section">
      <div className="pdetail-h">
        <Icon name="triggers" size={16} /> Triggers <span className="muted">{list?.length ?? ""}</span>
        <div className="spacer" />
        {canManage && !archived && (
          <button className="btn small" onClick={() => setEditing("new")}>
            + New
          </button>
        )}
      </div>
      {err && <div className="err-line small">{err}</div>}
      {list?.length === 0 && <div className="muted small">None. Schedules, webhooks and event reactions that start runs — ask Prime to propose one, or add it here.</div>}
      {list?.map((t) => (
        <TriggerRow
          key={t.id}
          projectId={projectId}
          t={t}
          canManage={canManage && !archived}
          now={now}
          onChanged={load}
          onEdit={() => setEditing(t)}
          onHistory={() => setHistory(t)}
          onSecret={setSecret}
        />
      ))}
      {editing && (
        <TriggerEditor
          projectId={projectId}
          trigger={editing === "new" ? null : editing}
          choices={choices}
          onClose={() => setEditing(null)}
          onSaved={(t, created) => {
            setEditing(null);
            load();
            if (created && t.source.kind === "webhook") setSecret(t);
          }}
        />
      )}
      {history && <HistoryModal projectId={projectId} trigger={history} onClose={() => setHistory(null)} />}
      {secret && <SecretModal projectId={projectId} trigger={secret} onClose={() => setSecret(null)} />}
    </div>
  );
}
