import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useAction } from "../../state/useAction";
import { modelLabel, parseModelList } from "../../util/models";
import { ModelDialog } from "../ui/ModelDialog";
import type { Project, WorkerType } from "../../api/types";

/** Project settings "Models": the default model/effort per built-in type, the optimizer's mode and the models it may choose from. */
export function ModelsSection({ p, canManage, onChanged }: { p: Project; canManage: boolean; onChanged: () => void }) {
  const [types, setTypes] = useState<WorkerType[]>([]);
  const [editing, setEditing] = useState<WorkerType | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  useEffect(() => {
    void api.workerTypes().then(setTypes).catch(() => {});
  }, []);
  const m = p.models;
  const selection = m?.selection ?? "off";
  const allowed = m?.allowed ?? ["haiku", "sonnet", "opus"];
  const [allowedText, setAllowedText] = useState(allowed.join(", "));
  useEffect(() => setAllowedText(allowed.join(", ")), [allowed.join(",")]); // eslint-disable-line react-hooks/exhaustive-deps
  const edit = !p.archived_at && canManage;
  return (
    <div className="pdetail-section">
      <div className="pdetail-h">Models</div>
      <div className="muted small">The model and effort roles of each built-in type run with in this project. A role's own setting and a pipeline node's win over these.</div>
      <div className="kv-mini">
        {types.map((t) => {
          const d = m?.type_defaults?.[t.id];
          return (
            <span key={t.id} style={{ display: "contents" }}>
              <span className="muted">{t.id}</span>
              <span className="small">
                {d ? modelLabel(d.model ?? t.model, d.effort ?? t.effort) : <span className="muted">{modelLabel(t.model, t.effort)} (type default)</span>}
                {edit && (
                  <>
                    {" "}
                    <button className="link small" aria-label={`Change the default for the ${t.id} type`} onClick={() => setEditing(t)}>
                      change
                    </button>
                  </>
                )}
              </span>
            </span>
          );
        })}
      </div>
      <div className="pv-row small">
        <label title="The model optimizer isn't built yet: the setting is stored, but no model is chosen automatically">
          optimizer{" "}
          <select
            aria-label="Optimizer mode"
            value={selection}
            disabled={!edit || working}
            onChange={(e) => void run(() => api.updateProject(p.id, { models: { selection: e.target.value as "off" | "advise" | "auto" } }), { after: onChanged })}
          >
            <option value="off">off</option>
            <option value="advise">advise (record only)</option>
            <option value="auto">auto</option>
          </select>
        </label>
        <label title="Models the optimizer may choose from, cheapest first">
          allowed{" "}
          <input
            aria-label="Allowed models"
            value={allowedText}
            disabled={!edit || working}
            onChange={(e) => setAllowedText(e.target.value)}
            onBlur={() => {
              const list = parseModelList(allowedText);
              if (list.join(",") !== allowed.join(",") && list.length > 0) void run(() => api.updateProject(p.id, { models: { allowed: list } }), { after: onChanged });
            }}
          />
        </label>
      </div>
      {err && <div className="err-line small">{err}</div>}
      {editing && (
        <ModelDialog
          title={`Default for the ${editing.id} type`}
          model={m?.type_defaults?.[editing.id]?.model}
          effort={m?.type_defaults?.[editing.id]?.effort}
          allowAuto={editing.kind !== "investigator"}
          inherit={`${modelLabel(editing.model, editing.effort)} from the type`}
          onSave={async (model, effort) => {
            await api.updateProject(p.id, { models: { type_defaults: { [editing.id]: model || effort ? { model, effort } : null } } });
            onChanged();
          }}
          onClose={() => setEditing(null)}
        />
      )}
    </div>
  );
}
