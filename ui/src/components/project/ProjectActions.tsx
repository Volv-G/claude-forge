import { hasRole } from "../../api/types";
import { useRef, useState } from "react";
import { useAction } from "../../state/useAction";
import { api } from "../../api/client";
import { useAuth } from "../../state/auth";
import { SessionPicker } from "../SessionPicker";
import type { ProjectDetail } from "../../api/types";

export function ProjectActions({
  p,
  busy,
  anyRunning,
  canManage,
  onChanged,
  onDeleted,
}: {
  p: ProjectDetail["project"];
  busy: boolean;
  anyRunning: boolean;
  canManage: boolean;
  onChanged: () => void;
  onDeleted: () => void;
}) {
  const { me } = useAuth();
  const isAdmin = !me?.auth_enabled || hasRole(me?.user?.role, "admin");
  const [err, setErr] = useState<string | null>(null);
  const { working, run } = useAction(setErr);
  const [picking, setPicking] = useState(false);
  const fileRef = useRef<HTMLInputElement>(null);
  const blocked = busy ? "Prime is working; stop it first" : anyRunning ? "The project has active runs" : null;

  const act = (fn: () => Promise<unknown>, after: () => void, confirmText?: string) => run(fn, { confirmText, after });
  if (!canManage) return null;
  return (
    <div className="pactions">
      {!p.archived_at && (
        <>
          <button
            className="link small"
            disabled={working || busy}
            title={busy ? "Stop Prime first" : "Prime continues an existing Claude Code session (by id, or upload its .jsonl)"}
            onClick={() => {
              const dirs = me?.policy?.session_dirs ?? [];
              const sid = window.prompt(
                "Session id to attach (works for folders granted with deploy\\grant-sessions.ps1).\nLeave empty to upload a .jsonl file instead." +
                  (dirs.length ? `\nSessions readable from: ${dirs.join(", ")}` : ""),
                "",
              );
              if (sid === null) return;
              const id = sid.trim();
              if (id)
                void act(
                  () => api.importPrimeSessionById(p.id, id),
                  onChanged,
                  `Attach session ${id}? Prime's next message continues it${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
              else fileRef.current?.click();
            }}
          >
            attach session…
          </button>
          <button className="link small" disabled={working || busy} onClick={() => setPicking(true)}>
            find session…
          </button>
          {picking && (
            <SessionPicker
              onClose={() => setPicking(false)}
              onPick={(s) => {
                setPicking(false);
                void act(
                  () => api.importPrimeSessionById(p.id, s.session_id),
                  onChanged,
                  `Attach session ${s.title || s.session_id} (${s.workspace})? Prime's next message continues it${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
              }}
            />
          )}
          <input
            ref={fileRef}
            type="file"
            accept=".jsonl,application/x-ndjson"
            hidden
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = "";
              if (f)
                void act(
                  () => api.importPrimeSession(p.id, f),
                  onChanged,
                  `Attach ${f.name}? Prime's next message continues that session${p.prime.session_id ? " and forgets its current conversation" : ""}.`,
                );
            }}
          />
        </>
      )}
      {canManage && !p.archived_at && (
        <button
          className="link small"
          disabled={working}
          title={p.paused_at ? "Let Prime and runs start again" : "No new Prime turns or runs; messages queue and nothing running is cancelled"}
          onClick={() => act(() => (p.paused_at ? api.resumeProject(p.id) : api.pauseProject(p.id)), onChanged)}
        >
          {p.paused_at ? "resume" : "pause"}
        </button>
      )}
      {p.archived_at ? (
        <button className="link small" disabled={working} onClick={() => act(() => api.updateProject(p.id, { archived: false }), onChanged)}>
          restore
        </button>
      ) : (
        <button
          className="link small"
          disabled={working || !!blocked}
          title={blocked ?? "Hide the project and make it read-only (no chat, no new runs); it can be restored"}
          onClick={() => act(() => api.updateProject(p.id, { archived: true }), onChanged, `Archive “${p.name}”? It becomes read-only until restored.`)}
        >
          archive
        </button>
      )}
      {isAdmin && (
        <button
          className="link small danger-link"
          disabled={working || !!blocked}
          title={blocked ?? "Delete the project"}
          onClick={() =>
            act(
              () => api.deleteProject(p.id),
              onDeleted,
              `Delete “${p.name}”? It disappears from Forge with its chat, graphs, roles and their workers. (Its folder is kept on the server, renamed to .deleted-…; runs stay in the run history; the workspace is not touched.)`,
            )
          }
        >
          delete
        </button>
      )}
      {err && <div className="err-line small">{err}</div>}
    </div>
  );
}
