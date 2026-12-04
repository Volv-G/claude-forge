import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { ModelsInfo } from "../../api/types";
import { supportedEfforts } from "../../util/models";
import { Modal } from "./Modal";

let modelsPromise: Promise<ModelsInfo> | null = null;

/** The allowed models and efforts (GET /api/models), fetched once. */
export function useModelsInfo(): ModelsInfo | null {
  const [info, setInfo] = useState<ModelsInfo | null>(null);
  useEffect(() => {
    modelsPromise ??= api.models();
    let alive = true;
    modelsPromise.then((m) => alive && setInfo(m)).catch(() => (modelsPromise = null));
    return () => {
      alive = false;
    };
  }, []);
  return info;
}

const INHERIT = "";
const CUSTOM = "__custom__";

/**
 * Pick a model and effort. `onSave` gets "" for "inherit / default" and the value otherwise; a rejected
 * promise shows its message. `inherit` says what "inherit" means here (e.g. "sonnet from the coder type").
 */
export function ModelDialog({
  title,
  model,
  effort,
  inherit,
  allowAuto = false,
  onSave,
  onClose,
}: {
  title: string;
  model?: string | null;
  effort?: string | null;
  inherit: string;
  allowAuto?: boolean;
  onSave: (model: string, effort: string) => Promise<unknown>;
  onClose: () => void;
}) {
  const info = useModelsInfo();
  const known = (m: string) => m === "" || (info?.aliases.includes(m) ?? false) || (allowAuto && m === "auto");
  const [choice, setChoice] = useState(model ?? "");
  const [custom, setCustom] = useState("");
  const [eff, setEff] = useState(effort ?? "");
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // A model that isn't an alias (a full id) opens as "other".
  useEffect(() => {
    if (info && model && !known(model)) {
      setChoice(CUSTOM);
      setCustom(model);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [info]);
  const value = choice === CUSTOM ? custom.trim() : choice;
  const efforts = info ? supportedEfforts(info, value || undefined) : [];
  const effortOk = !eff || efforts.includes(eff);
  const submit = async () => {
    setBusy(true);
    setErr(null);
    try {
      await onSave(value, eff);
      onClose();
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Modal title={title} onClose={onClose}>
      {!info && <div className="muted small">Loading…</div>}
      {info && (
        <>
          <label className="small">
            model
            <select aria-label="Model" value={choice} onChange={(e) => setChoice(e.target.value)}>
              <option value={INHERIT}>inherit ({inherit})</option>
              {info.aliases.map((a) => (
                <option key={a} value={a}>
                  {a}
                </option>
              ))}
              {allowAuto && <option value="auto">auto (let the model optimizer pick)</option>}
              <option value={CUSTOM}>other (a full model id)…</option>
            </select>
          </label>
          {choice === CUSTOM && (
            <label className="small">
              model id
              <input aria-label="Model id" value={custom} placeholder="claude-opus-4-5" onChange={(e) => setCustom(e.target.value)} />
            </label>
          )}
          <label className="small">
            effort
            <select aria-label="Effort" value={eff} onChange={(e) => setEff(e.target.value)}>
              <option value="">default</option>
              {info.efforts.map((x) => (
                <option key={x} value={x} disabled={!efforts.includes(x)}>
                  {x}
                  {efforts.includes(x) ? "" : ` (not supported by ${value})`}
                </option>
              ))}
            </select>
          </label>
          <div className="muted tiny">{info.default_note}</div>
          {!effortOk && <div className="callout error small">Effort {eff} isn't supported by {value}.</div>}
          {err && <div className="callout error small">{err}</div>}
          <div className="pv-row">
            <button className="btn primary small" disabled={busy || !effortOk || (choice === CUSTOM && !value)} onClick={() => void submit()}>
              Save
            </button>
            <button className="btn small" onClick={onClose}>
              Cancel
            </button>
          </div>
        </>
      )}
    </Modal>
  );
}
