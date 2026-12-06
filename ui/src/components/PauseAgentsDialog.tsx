import { useState } from "react";
import { api } from "../api/client";
import { Modal } from "./ui/Modal";
import { pauseChoices } from "../util/usageHold";

/** `datetime-local` value of a date in the browser's zone. */
function localInput(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** "Pause agents until…": a manual Forge-wide hold (prime role). */
export function PauseAgentsDialog({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const [until, setUntil] = useState(() => localInput(pauseChoices()[0].until));
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErr(null);
    try {
      await api.pauseAgents(new Date(until).toISOString(), note.trim() || undefined);
      onDone();
      onClose();
    } catch (e2) {
      setErr((e2 as Error).message);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal title="Pause agents until…" onClose={onClose}>
      <form className="form" onSubmit={(e) => void submit(e)}>
        <p className="muted small">No new agent sessions start until then (task nodes keep running); waiting work resumes afterwards.</p>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {pauseChoices().map((c) => (
            <button key={c.label} type="button" className="btn small" onClick={() => setUntil(localInput(c.until))}>
              {c.label}
            </button>
          ))}
        </div>
        <label className="field">
          <span className="field-label">until</span>
          <input type="datetime-local" value={until} onChange={(e) => setUntil(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">note (optional)</span>
          <input value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />
        </label>
        {err && <div className="callout error">{err}</div>}
        <button className="btn primary" type="submit" disabled={busy || !until}>
          {busy ? "Pausing…" : "Pause agents"}
        </button>
      </form>
    </Modal>
  );
}
