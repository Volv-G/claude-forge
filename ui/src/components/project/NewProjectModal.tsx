import { useState } from "react";
import { api, ApiError } from "../../api/client";
import { useAuth } from "../../state/auth";
import { Modal } from "../ui/Modal";
import { SessionPicker } from "../SessionPicker";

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
